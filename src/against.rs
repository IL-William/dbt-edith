//! The `--against` mode: one column compared with the same figure in another
//! dbt project, by the source columns the two share (0146).
//!
//! Invariants: a source column is `(schema, table, column)` read the way the
//! warehouse compares a name, and the database is never part of it, since each
//! project renders an `env_var` database as its own compile environment set
//! it. A column's fingerprint is the source columns it is built from, found by
//! one upstream walk over collin's edges, and it is kept per call: a column is
//! walked once however many times a candidate or a rule asks for it. The
//! search for the other project's column is a bounded walk downstream of the
//! shared source columns over value edges, never a pass over every column of
//! the other project, which can be very large. A source table's place is read
//! through `Places`, never `Node::place` alone: with `--table-suffix` a table
//! whose name ends in the suffix is the table without it on both sides, and a
//! guess never does that (0189). Nothing is served, written or run, and the
//! other project is read as dbt left it.

use crate::graph::{is_row_role, said_cut, ColRef, Gap, Graph, Kind};
use crate::keys::norm;
use crate::ls::{self, Output, ANSWERED, REFUSED};
use crate::ls_column::{self, Ask};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Write};
use std::rc::Rc;

/// How many of the other project's columns are fingerprinted and ranked: the
/// nearest by how many of this column's sources reach them.
const CANDIDATES: usize = 20;
/// How many of those the text card prints. JSON carries them all.
const PRINTED: usize = 5;
/// How many names a list of the text card holds before `+N` counts the rest.
const LISTED: usize = 12;

/// A source column: the identity two projects share when they read the same
/// table. Each part is lower case with its quotes off (`keys::norm`).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize)]
pub struct SourceCol {
    pub schema: String,
    pub table: String,
    pub column: String,
}

impl SourceCol {
    /// `SCHEMA.TABLE.COLUMN`, as a warehouse that folds to upper case prints it.
    fn said(&self) -> String {
        ls::field(&format!("{}.{}.{}", self.schema, self.table, self.column).to_uppercase())
    }

    fn table_said(&self) -> String {
        ls::field(&format!("{}.{}", self.schema, self.table).to_uppercase())
    }
}

/// Where one project's source tables are, by `(schema, table)`, with the
/// suffixes of `--table-suffix` cut from the table names. Built once a side and
/// read in place of `Node::place`, which other modes use as it is (0189).
pub struct Places {
    /// Each source node's place, cut; `None` for a node that is no source.
    by_node: Vec<Option<(String, String)>>,
    /// The enabled source nodes of each place, in node order.
    by_place: HashMap<(String, String), Vec<u32>>,
    /// The place the manifest has for each enabled source node that was cut.
    folded: BTreeMap<u32, (String, String)>,
}

/// `table` without the first of `suffixes` it ends with, unless that leaves
/// nothing: a table named as the suffix is a table.
fn cut(table: &str, suffixes: &[String]) -> Option<String> {
    suffixes.iter().find(|s| table.len() > s.len() && table.ends_with(s.as_str())).map(|s| table[..table.len() - s.len()].to_string())
}

impl Places {
    pub fn new(graph: &Graph, suffixes: &[String]) -> Self {
        let mut places = Places { by_node: vec![None; graph.nodes.len()], by_place: HashMap::new(), folded: BTreeMap::new() };
        for (i, n) in graph.nodes.iter().enumerate().filter(|(_, n)| n.kind == Kind::Source) {
            let own = n.place();
            let place = cut(&own.1, suffixes).map_or_else(|| own.clone(), |table| (own.0.clone(), table));
            // A disabled source declares no table anyone reads: it is in no place.
            if !n.disabled {
                places.by_place.entry(place.clone()).or_default().push(i as u32);
                if place != own {
                    places.folded.insert(i as u32, own);
                }
            }
            places.by_node[i] = Some(place);
        }
        places
    }

    /// The place of a source node; a node that is none keeps the place it has.
    fn of(&self, graph: &Graph, node: u32) -> (String, String) {
        self.by_node[node as usize].clone().unwrap_or_else(|| graph.nodes[node as usize].place())
    }

    fn get(&self, place: &(String, String)) -> &[u32] {
        self.by_place.get(place).map_or(&[], Vec::as_slice)
    }

    fn contains(&self, place: &(String, String)) -> bool {
        self.by_place.contains_key(place)
    }

    /// The tables as the manifest names them that were cut, among the source
    /// nodes a walk reached: a table declared both with and without the suffix
    /// is listed only when the walk went through the one that was cut.
    fn folded_among(&self, reached: &BTreeSet<u32>) -> Vec<(String, String)> {
        let own: BTreeSet<&(String, String)> = reached.iter().filter_map(|n| self.folded.get(n)).collect();
        own.into_iter().cloned().collect()
    }
}

/// How a source column reaches the column asked, the strongest role met on a
/// path: three classes are enough to tell a copied figure from a computed one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    /// passthrough, rename, cast.
    Copy,
    /// transform, aggregate, window, and a role the cache did not name: not
    /// known to be a copy.
    Computed,
    /// hash.
    Hashed,
}

impl Class {
    fn word(self) -> &'static str {
        match self {
            Class::Copy => "copy",
            Class::Computed => "computed",
            Class::Hashed => "hashed",
        }
    }
}

/// What an edge says of the value it carries.
enum Role {
    Value(Class),
    /// filter, join_key, dedup_key: the column decided which rows exist.
    Row,
}

/// collin's role for an edge it guessed from names where the SQL gave it none.
/// Read as a copy, since the edge carries one column's value, and marked on the
/// fingerprint so a reader knows the set rests on a guess (0146).
const INFERRED: &str = "inferred";

fn role(kind: &str) -> Role {
    match kind.to_ascii_lowercase().as_str() {
        "passthrough" | "rename" | "cast" | INFERRED => Role::Value(Class::Copy),
        "hash" => Role::Value(Class::Hashed),
        k if is_row_role(k) => Role::Row,
        _ => Role::Value(Class::Computed),
    }
}

/// What a column is built from: the source columns, by how they reach it, and
/// the models the walk crossed.
#[derive(Default, Clone, Debug)]
pub struct Fingerprint {
    /// The source columns whose values it is built from.
    pub value: BTreeMap<SourceCol, Class>,
    /// The source columns reached only through indirect edges: they decide
    /// which rows it holds, not what it is.
    pub rows: BTreeSet<SourceCol>,
    /// Where the walk ended on something that is not a source table: a seed,
    /// a snapshot, a column the SQL generates or one read from a table no node
    /// owns. Never shared.
    pub not_shared: BTreeSet<ColRef>,
    /// Whether collin gave up on a name somewhere on the walk, so the set may
    /// be short.
    pub partial: bool,
    /// Whether an edge on the walk is one collin inferred from names.
    pub inferred: bool,
    /// The nodes of the columns the walk visited, for their rules.
    pub models: BTreeSet<u32>,
    /// The source columns of `value`, as the graph holds them, for the depth.
    pub terminals: BTreeSet<ColRef>,
    /// The source nodes the walk reached by a value or a row: the tables it
    /// read, as the manifest declares them.
    pub sources: BTreeSet<u32>,
    /// The fewest value edges from this column up to one of its source columns
    /// the other project reads: the measure a candidate's hops give downstream
    /// of them, so a column as deep as this one is the likelier twin. Set by
    /// `with_depth`, which knows the other project; 0 until then.
    pub depth: u32,
    /// The model and the column asked, case-folded: the last tie-break between
    /// candidates the lineage cannot tell apart.
    pub named: (String, String),
}

/// What reaches a column on the way up: the strongest class by a path of
/// value edges, if any, and whether some path crossed an indirect edge.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Reach {
    value: Option<Class>,
    row: bool,
}

/// The `SourceCol` of a column of a source node.
fn source_col(graph: &Graph, places: &Places, c: ColRef) -> SourceCol {
    let node = &graph.nodes[c.node as usize];
    let (schema, table) = places.of(graph, c.node);
    SourceCol { schema, table, column: norm(&node.columns[c.col as usize].name) }
}

/// A gap that means a name was lost. A chain past collin's step limit loses
/// none: all its edges are there (0141).
fn lost(g: &Gap) -> bool {
    g.reason != "steps_capped" && !g.name.is_empty()
}

/// The fingerprint of `start`: an upstream walk over all levels, the indirect
/// edges crossed at every one. Each column carries the best it was reached by,
/// and is walked again only when a better one arrives, so the work is a few
/// visits a column and ends on a cycle.
pub fn fingerprint(graph: &Graph, places: &Places, start: ColRef) -> Fingerprint {
    let mut fp = Fingerprint::default();
    let Some(cll) = graph.cll.as_ref() else { return fp };
    let mut seen: HashMap<ColRef, Reach> = HashMap::new();
    seen.insert(start, Reach { value: Some(Class::Copy), row: false });
    let mut work = vec![start];
    while let Some(c) = work.pop() {
        let here = seen[&c];
        for e in cll.incoming(c).filter(|e| e.from != c) {
            // What goes on from `c` along this edge: a value edge carries the
            // value on, stronger for the role met; an indirect edge turns
            // everything above it into rows, once `c` is reached at all.
            let (value, row) = match role(&cll.kinds[e.kind as usize]) {
                Role::Row => (None, true),
                Role::Value(class) => (here.value.map(|v| v.max(class)), here.row),
            };
            let slot = seen.entry(e.from).or_default();
            let better = Reach { value: slot.value.max(value), row: slot.row || row };
            if better != *slot {
                *slot = better;
                work.push(e.from);
            }
        }
    }
    let mut rows: BTreeSet<SourceCol> = BTreeSet::new();
    for (&c, reach) in &seen {
        let node = &graph.nodes[c.node as usize];
        fp.models.insert(c.node);
        // The marks are those of the value: a gap or a guess met only on a
        // path through a filter or a join key says nothing of the sources.
        if reach.value.is_some() {
            fp.partial |= cll.partial(c).any(lost);
        }
        let (mut any, mut valued) = (false, false);
        for e in cll.incoming(c).filter(|e| e.from != c) {
            any = true;
            if reach.value.is_some() {
                fp.inferred |= cll.kinds[e.kind as usize].eq_ignore_ascii_case(INFERRED);
            }
            valued |= matches!(role(&cll.kinds[e.kind as usize]), Role::Value(_));
        }
        // A column no value edge enters is where its value starts, and so is
        // one the SQL sets or one read from a table no node owns.
        if let Some(class) = reach.value.filter(|_| !valued || cll.outside(c) || cll.root(c).is_some()) {
            if node.kind == Kind::Source {
                fp.terminals.insert(c);
                fp.sources.insert(c.node);
                let slot = fp.value.entry(source_col(graph, places, c)).or_insert(class);
                *slot = (*slot).max(class);
            } else {
                fp.not_shared.insert(c);
            }
        }
        if reach.row && !any && node.kind == Kind::Source {
            fp.sources.insert(c.node);
            rows.insert(source_col(graph, places, c));
        }
    }
    fp.rows = rows.into_iter().filter(|s| !fp.value.contains_key(s)).collect();
    fp.named = named(graph, start);
    fp
}

/// The model and the column names of `c`, case-folded.
fn named(graph: &Graph, c: ColRef) -> (String, String) {
    let n = &graph.nodes[c.node as usize];
    (n.name.to_lowercase(), n.columns[c.col as usize].name.to_lowercase())
}

/// What a candidate's names say of the column asked, to rank by after the
/// lineage has: the column's name equal, then the model's too. Only ever a
/// tie-break (0146): the more equal names the earlier, hence the `Reverse`.
fn same_name(own: &(String, String), graph: &Graph, c: ColRef) -> std::cmp::Reverse<(bool, bool)> {
    let (model, column) = named(graph, c);
    std::cmp::Reverse((column == own.1, column == own.1 && model == own.0))
}

impl Fingerprint {
    /// This fingerprint with its depth counted to the source columns the
    /// search starts from, those whose table and column the other project
    /// has: a nearer source only this project reads would shorten it, and
    /// no candidate's hops start there.
    fn with_depth(mut self, graph: &Graph, here: &Places, start: ColRef, there: &Graph, places: &Places) -> Self {
        let shared: HashSet<ColRef> = self
            .terminals
            .iter()
            .copied()
            .filter(|&t| {
                let s = source_col(graph, here, t);
                places.get(&(s.schema.clone(), s.table.clone())).iter().any(|&n| there.col_slot(n, &s.column).is_some())
            })
            .collect();
        if let Some(cll) = graph.cll.as_ref() {
            self.depth = depth_of(cll, start, &shared);
        }
        self
    }
}

/// The fewest value edges from `start` up to a column of `terminals`, by a
/// breadth-first walk over value edges; 0 when it reaches none.
fn depth_of(cll: &crate::graph::ColLineage, start: ColRef, terminals: &HashSet<ColRef>) -> u32 {
    let mut seen: HashSet<ColRef> = HashSet::from([start]);
    let mut queue = std::collections::VecDeque::from([(start, 0u32)]);
    while let Some((c, hops)) = queue.pop_front() {
        if terminals.contains(&c) {
            return hops;
        }
        for e in cll.incoming(c).filter(|e| e.from != c && matches!(role(&cll.kinds[e.kind as usize]), Role::Value(_))) {
            if seen.insert(e.from) {
                queue.push_back((e.from, hops + 1));
            }
        }
    }
    0
}

/// The fingerprints of one project, each walked once per call.
pub struct Prints<'a> {
    graph: &'a Graph,
    places: &'a Places,
    memo: HashMap<ColRef, Rc<Fingerprint>>,
    /// How many walks were made, for the test that pins the memo.
    pub walks: usize,
}

impl<'a> Prints<'a> {
    pub fn new(graph: &'a Graph, places: &'a Places) -> Self {
        Prints { graph, places, memo: HashMap::new(), walks: 0 }
    }

    pub fn get(&mut self, c: ColRef) -> Rc<Fingerprint> {
        if let Some(f) = self.memo.get(&c) {
            return f.clone();
        }
        self.walks += 1;
        let f = Rc::new(fingerprint(self.graph, self.places, c));
        self.memo.insert(c, f.clone());
        f
    }
}

/// The source columns the value of a column is built from, for every column a
/// rule reads: what `Fingerprint::value` holds, without its classes and without
/// the walk through filters and join keys that a fingerprint also makes for
/// its models. One memo serves all the columns of a side, each column resolved
/// once from the sets of the columns it is built from, so the cost is that of
/// the value edges above them, not of a walk a column (0146).
pub struct ValueSources<'a> {
    graph: &'a Graph,
    places: &'a Places,
    memo: HashMap<ColRef, Rc<Vec<ColRef>>>,
    /// How many resolutions walked, for the test that pins the memo.
    pub walks: usize,
}

/// One column met on a resolution, as Tarjan's walk keeps it.
struct Met {
    index: usize,
    low: usize,
    on_stack: bool,
    /// The columns it is built from, by value edges.
    from: Vec<ColRef>,
}

impl<'a> ValueSources<'a> {
    pub fn new(graph: &'a Graph, places: &'a Places) -> Self {
        ValueSources { graph, places, memo: HashMap::new(), walks: 0 }
    }

    /// The columns of a source node that `c` is built from, sorted. A column
    /// is where its value starts when no value edge enters it, or when it is
    /// one the SQL sets or one read from a table no node owns (as in
    /// `fingerprint`). A cycle of value edges is one set for all its columns.
    pub fn get(&mut self, c: ColRef) -> Rc<Vec<ColRef>> {
        if let Some(set) = self.memo.get(&c) {
            return set.clone();
        }
        self.walks += 1;
        let graph = self.graph;
        let Some(cll) = graph.cll.as_ref() else { return Rc::default() };
        let met_at = |c: ColRef, index: usize| {
            let mut from: Vec<ColRef> = cll
                .incoming(c)
                .filter(|e| e.from != c && matches!(role(&cll.kinds[e.kind as usize]), Role::Value(_)))
                .map(|e| e.from)
                .collect();
            from.sort_unstable();
            from.dedup();
            Met { index, low: index, on_stack: true, from }
        };
        let mut met: HashMap<ColRef, Met> = HashMap::new();
        let mut stack: Vec<ColRef> = Vec::new();
        let mut calls: Vec<(ColRef, usize)> = vec![(c, 0)];
        met.insert(c, met_at(c, 0));
        stack.push(c);
        while let Some(&(at, i)) = calls.last() {
            if let Some(&up) = met[&at].from.get(i) {
                calls.last_mut().unwrap().1 += 1;
                if self.memo.contains_key(&up) {
                    continue;
                }
                match met.get(&up) {
                    None => {
                        met.insert(up, met_at(up, met.len()));
                        stack.push(up);
                        calls.push((up, 0));
                    }
                    Some(m) if m.on_stack => {
                        let index = m.index;
                        let low = &mut met.get_mut(&at).unwrap().low;
                        *low = (*low).min(index);
                    }
                    Some(_) => {}
                }
                continue;
            }
            calls.pop();
            let (index, low) = (met[&at].index, met[&at].low);
            if index == low {
                let mut members = Vec::new();
                while let Some(m) = stack.pop() {
                    met.get_mut(&m).unwrap().on_stack = false;
                    members.push(m);
                    if m == at {
                        break;
                    }
                }
                let mut own: Vec<ColRef> = Vec::new();
                let mut inputs: Vec<Rc<Vec<ColRef>>> = Vec::new();
                for &m in &members {
                    let valued = !met[&m].from.is_empty();
                    if (!valued || cll.outside(m) || cll.root(m).is_some()) && graph.nodes[m.node as usize].kind == Kind::Source {
                        own.push(m);
                    }
                    for up in &met[&m].from {
                        if let Some(set) = self.memo.get(up) {
                            if !inputs.iter().any(|i| Rc::ptr_eq(i, set)) {
                                inputs.push(set.clone());
                            }
                        }
                    }
                }
                let set = if own.is_empty() && inputs.len() == 1 {
                    inputs.pop().unwrap()
                } else {
                    let mut all = own;
                    for i in &inputs {
                        all.extend(i.iter().copied());
                    }
                    all.sort_unstable();
                    all.dedup();
                    Rc::new(all)
                };
                for m in members {
                    self.memo.insert(m, set.clone());
                }
            }
            if let Some(&(parent, _)) = calls.last() {
                let low = met[&at].low;
                let l = &mut met.get_mut(&parent).unwrap().low;
                *l = (*l).min(low);
            }
        }
        self.memo[&c].clone()
    }
}

/// A column of the other project reached downstream of the shared sources.
pub struct Candidate {
    pub at: ColRef,
    /// How many of this column's sources reach it.
    pub hits: u32,
    /// The fewest edges from any of those sources.
    pub hops: u32,
}

/// The columns of the other project built from the source columns of `here`:
/// from each shared source column one breadth-first walk downstream over value
/// edges, the columns it reaches counted by how many of the sources reach them
/// and by the fewest edges from one. The nearest `CANDIDATES` by hits, then
/// hops, then name, and how many columns were reached in all. Hops come before
/// the name because a column built straight from the sources is likelier the
/// match than the aggregates downstream of it, which an alphabet would put
/// first. A row edge fans out to every column of a model, so it is not walked.
pub fn candidates(here: &Fingerprint, there: &Graph, places: &Places) -> (Vec<Candidate>, usize) {
    let Some(cll) = there.cll.as_ref() else { return (Vec::new(), 0) };
    // One walk a shared source column, from every column of the other project
    // that reads it: two declarations of one table are one source, and a
    // column they both reach is reached from it once.
    let mut groups: Vec<Vec<ColRef>> = Vec::new();
    for s in here.value.keys() {
        let mut starts: Vec<ColRef> = Vec::new();
        for &n in places.get(&(s.schema.clone(), s.table.clone())) {
            if let Some(col) = there.col_slot(n, &s.column) {
                starts.push(ColRef { node: n, col });
            }
        }
        starts.sort_unstable();
        starts.dedup();
        if !starts.is_empty() {
            groups.push(starts);
        }
    }
    let mut reach: HashMap<ColRef, (u32, u32)> = HashMap::new();
    // The walk that last reached a column, so one walk crosses it once.
    let mut last: HashMap<ColRef, u32> = HashMap::new();
    for (i, starts) in groups.iter().enumerate() {
        let id = i as u32 + 1;
        let mut queue = std::collections::VecDeque::new();
        for &s in starts {
            last.insert(s, id);
            queue.push_back((s, 0u32));
        }
        while let Some((c, hops)) = queue.pop_front() {
            for e in cll.outgoing(c).iter().filter(|e| e.to != c && !cll.is_indirect(e)) {
                if last.insert(e.to, id) == Some(id) {
                    continue;
                }
                let slot = reach.entry(e.to).or_insert((0, u32::MAX));
                slot.0 += 1;
                slot.1 = slot.1.min(hops + 1);
                queue.push_back((e.to, hops + 1));
            }
        }
    }
    let mut reached: Vec<Candidate> = reach
        .into_iter()
        .filter(|(c, _)| there.nodes[c.node as usize].kind != Kind::Source)
        .map(|(at, (hits, hops))| Candidate { at, hits, hops })
        .collect();
    let considered = reached.len();
    let by_name = |c: &ColRef| {
        let n = &there.nodes[c.node as usize];
        (n.name.as_str(), n.id.as_str(), n.columns[c.col as usize].name.as_str())
    };
    let apart = |c: &Candidate| c.hops.abs_diff(here.depth);
    // Keys made once each: the names are lower-cased and copied a candidate,
    // not a comparison.
    reached.sort_by_cached_key(|c| {
        let (model, id, column) = by_name(&c.at);
        (
            std::cmp::Reverse(c.hits),
            apart(c),
            c.hops,
            same_name(&here.named, there, c.at),
            model.to_string(),
            id.to_string(),
            column.to_string(),
        )
    });
    reached.truncate(CANDIDATES);
    (reached, considered)
}

/// A column of the other project set against this one's fingerprint.
struct Compared {
    at: ColRef,
    reached: Option<u32>,
    hops: Option<u32>,
    shares: usize,
    /// How many of the shared sources reach both by the same class.
    agree: usize,
    union: usize,
    missing: Vec<SourceCol>,
    extra: Vec<SourceCol>,
    print: Rc<Fingerprint>,
}

fn compare(here: &Fingerprint, found: (ColRef, Option<(u32, u32)>), print: Rc<Fingerprint>) -> Compared {
    let (at, reach) = found;
    let shares = here.value.keys().filter(|s| print.value.contains_key(*s)).count();
    Compared {
        at,
        reached: reach.map(|r| r.0),
        hops: reach.map(|r| r.1),
        shares,
        agree: here.value.iter().filter(|(s, c)| print.value.get(*s) == Some(*c)).count(),
        union: here.value.len() + print.value.len() - shares,
        missing: here.value.keys().filter(|s| !print.value.contains_key(*s)).cloned().collect(),
        extra: print.value.keys().filter(|s| !here.value.contains_key(*s)).cloned().collect(),
        print,
    }
}

/// A rule's text with the mark of a cut, as the other modes print it.
type Text = (String, bool);

/// The rules of the models one side crossed, by what they read.
#[derive(Default)]
struct SideRules {
    /// By clause and the source columns the rule reads.
    placed: BTreeMap<(String, BTreeSet<SourceCol>), BTreeSet<Text>>,
    /// The rules none of whose columns resolves to a source, by clause.
    unplaced: BTreeMap<String, BTreeSet<Text>>,
}

/// The rules of `models`, each resolved to source columns: a source's column
/// is its own, a model's is the value set of that column (`ValueSources`), and
/// a column of a table no node owns resolves to nothing.
fn side_rules(values: &mut ValueSources<'_>, models: &BTreeSet<u32>) -> SideRules {
    let graph = values.graph;
    let mut rules = SideRules::default();
    let Some(cll) = graph.cll.as_ref() else { return rules };
    for &m in models {
        for r in cll.rules_of(m) {
            let mut sources: BTreeSet<SourceCol> = BTreeSet::new();
            for c in &r.columns {
                let Some(&i) = graph.index.get(c.node.as_str()) else { continue };
                let node = &graph.nodes[i as usize];
                if node.kind == Kind::Source {
                    let (schema, table) = values.places.of(graph, i);
                    sources.insert(SourceCol { schema, table, column: norm(&c.column) });
                } else if let Some(col) = graph.col_slot(i, &c.column) {
                    sources.extend(values.get(ColRef { node: i, col }).iter().map(|&s| source_col(graph, values.places, s)));
                }
            }
            let clause = r.clause.trim().to_string();
            let text = (r.text.clone(), r.cut);
            if sources.is_empty() {
                rules.unplaced.entry(clause).or_default().insert(text);
            } else {
                rules.placed.entry((clause, sources)).or_default().insert(text);
            }
        }
    }
    rules
}

#[derive(serde::Serialize)]
struct TextOut {
    text: String,
    cut: bool,
}

fn texts(set: &BTreeSet<Text>) -> Vec<TextOut> {
    set.iter().map(|(text, cut)| TextOut { text: text.clone(), cut: *cut }).collect()
}

/// A rule both sides apply, or one side only: `here` and `there` hold the
/// texts each side writes, one of them empty for a rule on one side.
#[derive(serde::Serialize)]
struct RuleOut {
    clause: String,
    sources: Vec<SourceCol>,
    here: Vec<TextOut>,
    there: Vec<TextOut>,
    /// Whether it reads a table the value of this column or of the match is
    /// built from: such a rule is listed before the others (0189).
    on_value_tables: bool,
    /// A filter on one side only: its source columns the other side reads as
    /// value sources, so a flag it applies as a WHERE and the other computes
    /// with shows on the line (0189).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    in_other_value: Vec<SourceCol>,
}

/// A rule here and a rule there on the same clause whose source columns nest:
/// one side reads the columns of the other and more.
#[derive(serde::Serialize)]
struct NearOut {
    clause: String,
    /// The columns both read.
    sources: Vec<SourceCol>,
    /// What only the here rule reads; one of the two is empty.
    here_also: Vec<SourceCol>,
    there_also: Vec<SourceCol>,
    here: Vec<TextOut>,
    there: Vec<TextOut>,
    on_value_tables: bool,
    /// The columns of the here rule that the other project reads as value
    /// sources, and those of the there rule that this project does.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    here_in_other_value: Vec<SourceCol>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    there_in_other_value: Vec<SourceCol>,
}

#[derive(serde::Serialize)]
struct UnplacedOut {
    clause: String,
    texts: Vec<TextOut>,
}

#[derive(serde::Serialize, Default)]
struct RulesOut {
    /// The column of the other project the rules were set against.
    against: String,
    /// Whether the cache of each side lists any rule at all. A side without
    /// any leaves the groups empty: a rule listed on one side only would read
    /// as one the other does not apply.
    here_in_cache: bool,
    there_in_cache: bool,
    both: Vec<RuleOut>,
    near: Vec<NearOut>,
    here_only: Vec<RuleOut>,
    there_only: Vec<RuleOut>,
    unplaced_here: Vec<UnplacedOut>,
    unplaced_there: Vec<UnplacedOut>,
}

/// The clauses that keep or drop rows.
fn is_filter(clause: &str) -> bool {
    ["WHERE", "HAVING", "QUALIFY"].iter().any(|f| clause.eq_ignore_ascii_case(f))
}

/// The order of the clauses in a group: what decides which rows exist, then
/// what joins, then the rest.
fn clause_rank(clause: &str) -> u8 {
    if is_filter(clause) {
        0
    } else if clause.eq_ignore_ascii_case("JOIN") {
        1
    } else {
        2
    }
}

/// A rule's key: its clause and the source columns it reads.
type RuleKey = (String, BTreeSet<SourceCol>);

/// The rules of both sides in the groups the card prints, each group in the
/// order that puts what decides the value first (0189): filters before joins
/// before the rest, then those reading a table the value of this column or of
/// the match comes from, then the narrower, then the clause and the columns, as
/// the groups were ordered before, so the same pair prints the same on every
/// start (0055).
fn rules_out(here: &SideRules, there: &SideRules, fp: &Fingerprint, best: &Fingerprint) -> RulesOut {
    let mut out = RulesOut::default();
    let tables: HashSet<(&str, &str)> = fp.value.keys().chain(best.value.keys()).map(|s| (s.schema.as_str(), s.table.as_str())).collect();
    let on_tables = |sources: &BTreeSet<SourceCol>| sources.iter().any(|s| tables.contains(&(s.schema.as_str(), s.table.as_str())));
    let listing = |k: &RuleKey| (clause_rank(&k.0), u8::from(!on_tables(&k.1)), k.1.len());
    let columns = |sources: &BTreeSet<SourceCol>| sources.iter().cloned().collect::<Vec<_>>();
    // The columns of a filter the other side reads as value sources.
    let in_value = |k: &RuleKey, other: &BTreeMap<SourceCol, Class>| -> Vec<SourceCol> {
        if is_filter(&k.0) {
            k.1.iter().filter(|s| other.contains_key(*s)).cloned().collect()
        } else {
            Vec::new()
        }
    };
    let mut h_only: Vec<(&RuleKey, &BTreeSet<Text>)> = Vec::new();
    let mut t_only: Vec<(&RuleKey, &BTreeSet<Text>)> = Vec::new();
    let mut both: Vec<(&RuleKey, &BTreeSet<Text>, &BTreeSet<Text>)> = Vec::new();
    for (k, h) in &here.placed {
        match there.placed.get(k) {
            Some(t) => both.push((k, h, t)),
            None => h_only.push((k, h)),
        }
    }
    for (k, t) in &there.placed {
        if !here.placed.contains_key(k) {
            t_only.push((k, t));
        }
    }
    // The maps are in key order and these sorts are stable, so a tie falls to
    // the clause and the columns.
    both.sort_by_cached_key(|(k, ..)| listing(k));
    for (k, h, t) in both {
        out.both.push(RuleOut {
            clause: k.0.clone(),
            sources: columns(&k.1),
            here: texts(h),
            there: texts(t),
            on_value_tables: on_tables(&k.1),
            in_other_value: Vec::new(),
        });
    }
    h_only.sort_by_cached_key(|(k, _)| listing(k));
    t_only.sort_by_cached_key(|(k, _)| listing(k));

    // Pairs of a rule here and a rule there of one clause whose columns nest
    // (the smaller set is inside the other) and the smaller is at least half
    // the larger, taken the fewest extra columns first, each rule once. Found
    // through an index of (clause, column) to the rules there: one pass over
    // the columns of a rule here counts, for each rule there, how many it
    // shares, and the sets nest when that is the size of the smaller. No set
    // is compared as a whole, which on thousands of wide rules took seconds.
    let mut by_column: HashMap<(&str, &SourceCol), Vec<usize>> = HashMap::new();
    for (j, (k, _)) in t_only.iter().enumerate() {
        for s in &k.1 {
            by_column.entry((k.0.as_str(), s)).or_default().push(j);
        }
    }
    let mut shared = vec![0usize; t_only.len()];
    let mut touched: Vec<usize> = Vec::new();
    let mut pairs: Vec<(usize, usize, usize)> = Vec::new();
    for (i, (hk, _)) in h_only.iter().enumerate() {
        for s in &hk.1 {
            for &j in by_column.get(&(hk.0.as_str(), s)).into_iter().flatten() {
                if shared[j] == 0 {
                    touched.push(j);
                }
                shared[j] += 1;
            }
        }
        for j in touched.drain(..) {
            let (own, other) = (hk.1.len(), t_only[j].0 .1.len());
            let (small, large) = (own.min(other), own.max(other));
            if shared[j] == small && small * 2 >= large {
                pairs.push((large - small, i, j));
            }
            shared[j] = 0;
        }
    }
    // The tuple is unique, so the order is the same on every start.
    pairs.sort_unstable();
    let (mut used_h, mut used_t) = (vec![false; h_only.len()], vec![false; t_only.len()]);
    for (_, i, j) in pairs {
        if used_h[i] || used_t[j] {
            continue;
        }
        (used_h[i], used_t[j]) = (true, true);
        let ((hk, h), (tk, t)) = (h_only[i], t_only[j]);
        let all: BTreeSet<SourceCol> = hk.1.union(&tk.1).cloned().collect();
        out.near.push(NearOut {
            clause: hk.0.clone(),
            sources: columns(&hk.1.intersection(&tk.1).cloned().collect()),
            here_also: hk.1.difference(&tk.1).cloned().collect(),
            there_also: tk.1.difference(&hk.1).cloned().collect(),
            here: texts(h),
            there: texts(t),
            on_value_tables: on_tables(&all),
            here_in_other_value: in_value(hk, &best.value),
            there_in_other_value: in_value(tk, &fp.value),
        });
    }
    out.near.sort_by_cached_key(|n| (clause_rank(&n.clause), u8::from(!n.on_value_tables), n.here_also.len() + n.there_also.len()));
    for (k, h) in h_only.iter().enumerate().filter(|(i, _)| !used_h[*i]).map(|(_, rule)| rule) {
        out.here_only.push(RuleOut {
            clause: k.0.clone(),
            sources: columns(&k.1),
            here: texts(h),
            there: Vec::new(),
            on_value_tables: on_tables(&k.1),
            in_other_value: in_value(k, &best.value),
        });
    }
    for (k, t) in t_only.iter().enumerate().filter(|(j, _)| !used_t[*j]).map(|(_, rule)| rule) {
        out.there_only.push(RuleOut {
            clause: k.0.clone(),
            sources: columns(&k.1),
            here: Vec::new(),
            there: texts(t),
            on_value_tables: on_tables(&k.1),
            in_other_value: in_value(k, &fp.value),
        });
    }
    let unplaced = |side: &SideRules| side.unplaced.iter().map(|(c, t)| UnplacedOut { clause: c.clone(), texts: texts(t) }).collect();
    out.unplaced_here = unplaced(here);
    out.unplaced_there = unplaced(there);
    out
}

#[derive(serde::Serialize)]
struct ValueOut {
    source: SourceCol,
    class: Class,
}

/// A fingerprint as the JSON copy carries it.
#[derive(serde::Serialize)]
struct PrintOut {
    value: Vec<ValueOut>,
    rows: Vec<SourceCol>,
    not_shared: Vec<String>,
    partial: bool,
    inferred: bool,
}

#[derive(serde::Serialize)]
struct MatchOut {
    /// `model.column`, the model by the name the other modes print.
    name: String,
    unique_id: String,
    /// How many of this column's sources reach it downstream; left out when
    /// `--with` named it and no search found it.
    #[serde(skip_serializing_if = "Option::is_none")]
    reached_from: Option<u32>,
    /// The fewest edges from one of those sources; left out likewise.
    #[serde(skip_serializing_if = "Option::is_none")]
    hops: Option<u32>,
    shares: usize,
    /// How many value sources this column has: the `b` of `shares a of b`.
    of: usize,
    /// How many sources the two have together, the ranking's denominator.
    union: usize,
    missing: Vec<SourceCol>,
    extra: Vec<SourceCol>,
    fingerprint: PrintOut,
}

/// A table both projects read, with the database each renders for it.
#[derive(serde::Serialize)]
struct TableOut {
    schema: String,
    table: String,
    here: String,
    there: String,
}

#[derive(serde::Serialize)]
struct Card {
    column: String,
    against: String,
    fingerprint: PrintOut,
    tables: Vec<TableOut>,
    /// The tables `--table-suffix` read as the table without the suffix, of
    /// those this column and the match read, as `SCHEMA.TABLE` of the manifest.
    folded: FoldedOut,
    candidates_considered: usize,
    matches: Vec<MatchOut>,
    rules: Option<RulesOut>,
    #[serde(skip)]
    none_because: &'static str,
    /// Whether `--table-suffix` was given: the card then says what it folded,
    /// if only that it folded nothing.
    #[serde(skip)]
    suffixed: bool,
}

#[derive(serde::Serialize, Default)]
struct FoldedOut {
    here: Vec<String>,
    there: Vec<String>,
}

/// `model.column` as the answer names it: the model as `ls::label` does, so a
/// name two nodes share is its unique_id.
fn name_of(graph: &Graph, shared: &HashSet<&str>, c: ColRef) -> String {
    let n = &graph.nodes[c.node as usize];
    ls::field(&format!("{}.{}", ls::label(n, shared), n.columns[c.col as usize].name))
}

fn print_out(graph: &Graph, shared: &HashSet<&str>, fp: &Fingerprint) -> PrintOut {
    PrintOut {
        value: fp.value.iter().map(|(s, c)| ValueOut { source: s.clone(), class: *c }).collect(),
        rows: fp.rows.iter().cloned().collect(),
        not_shared: fp.not_shared.iter().map(|&c| name_of(graph, shared, c)).collect(),
        partial: fp.partial,
        inferred: fp.inferred,
    }
}

/// The databases the two projects render for the tables a fingerprint reads.
fn tables_of(fp: &Fingerprint, here: &Graph, places_here: &Places, there: &Graph, places_there: &Places) -> Vec<TableOut> {
    let mut seen: BTreeSet<(String, String)> = fp.value.keys().chain(fp.rows.iter()).map(|s| (s.schema.clone(), s.table.clone())).collect();
    let database = |g: &Graph, places: &Places, k: &(String, String)| places.get(k).first().map(|&i| g.nodes[i as usize].database.clone());
    let mut out = Vec::new();
    while let Some(k) = seen.pop_first() {
        if let (Some(h), Some(t)) = (database(here, places_here, &k), database(there, places_there, &k)) {
            out.push(TableOut { schema: k.0, table: k.1, here: h, there: t });
        }
    }
    out
}

fn table_said(table: &(String, String)) -> String {
    ls::field(&format!("{}.{}", table.0, table.1).to_uppercase())
}

/// A list of the text card: the names joined, `none` for an empty one, and the
/// rest counted past `LISTED`. `trimmed` records that something was cut.
fn listed(names: &[String], trimmed: &mut bool) -> String {
    match names.len() {
        0 => "none".to_string(),
        n if n <= LISTED => names.join(", "),
        n => {
            *trimmed = true;
            format!("{}, +{}", names[..LISTED].join(", "), n - LISTED)
        }
    }
}

fn said_list(sources: &[SourceCol], trimmed: &mut bool) -> String {
    listed(&sources.iter().map(SourceCol::said).collect::<Vec<_>>(), trimmed)
}

/// A rule's texts on one line, each in backticks, a cut one marked.
fn quoted(texts: &[TextOut]) -> String {
    texts.iter().map(|t| format!("`{}`", ls::field(&said_cut(&t.text, t.cut)))).collect::<Vec<_>>().join(", ")
}

fn tables_word(n: usize) -> String {
    if n == 1 {
        "1 source table".to_string()
    } else {
        format!("{n} source tables")
    }
}

/// The text card: one fact a line, the word that tells it apart first, a list
/// that is empty said as `none` and a section with nothing to say left out.
fn render(card: &Card, trimmed: &mut bool, rules_cut: &mut bool) -> Vec<String> {
    let mut lines = vec![format!("{}  against {}", card.column, card.against)];
    let fp = &card.fingerprint;
    let value: Vec<String> = fp.value.iter().map(|v| format!("{} {}", v.source.said(), v.class.word())).collect();
    let marks = format!("{}{}", if fp.partial { " (partial)" } else { "" }, if fp.inferred { " (inferred)" } else { "" });
    lines.push(format!("  sources, value   {}{marks}", listed(&value, trimmed)));
    if !fp.rows.is_empty() {
        lines.push(format!("  sources, rows    {}", said_list(&fp.rows, trimmed)));
    }
    if !fp.not_shared.is_empty() {
        lines.push(format!("  not a shared source   {}", listed(&fp.not_shared, trimmed)));
    }
    // One line for the tables that share a pair of databases, which is most of
    // the time all of them: a project and its twin differ in the database alone.
    let mut databases: BTreeMap<(&str, &str), Vec<String>> = BTreeMap::new();
    for t in card.tables.iter().filter(|t| !t.here.is_empty() && !t.there.is_empty() && !t.here.eq_ignore_ascii_case(&t.there)) {
        let table = SourceCol { schema: t.schema.clone(), table: t.table.clone(), column: String::new() }.table_said();
        databases.entry((t.here.as_str(), t.there.as_str())).or_default().push(table);
    }
    for ((here, there), tables) in databases {
        lines.push(format!("  databases   {}   here {}   there {}", listed(&tables, trimmed), ls::field(here), ls::field(there)));
    }
    if card.suffixed {
        lines.push(format!(
            "  tables folded   here {}   there {}",
            listed(&card.folded.here, trimmed),
            listed(&card.folded.there, trimmed)
        ));
    }
    if card.matches.is_empty() {
        lines.push(format!("  matches   {}", card.none_because));
        return lines;
    }
    lines.push("  matches".to_string());
    for m in card.matches.iter().take(PRINTED) {
        lines.push(format!(
            "    {}   shares {} of {}   missing {}   extra {}",
            m.name,
            m.shares,
            m.of,
            said_list(&m.missing, trimmed),
            said_list(&m.extra, trimmed),
        ));
    }
    let Some(rules) = &card.rules else { return lines };
    for (side, in_cache) in [("here", rules.here_in_cache), ("there", rules.there_in_cache)] {
        if !in_cache {
            lines.push(format!("  rules, {side}   no rules in the cache"));
        }
    }
    if !(rules.here_in_cache && rules.there_in_cache) {
        return lines;
    }
    // A group of rules is cut at the length of a list, `+N` counting the rest.
    let more = |n: usize, lines: &mut Vec<String>, rules_cut: &mut bool| {
        if n > LISTED {
            *rules_cut = true;
            lines.push(format!("    +{}", n - LISTED));
        }
    };
    if rules.both.is_empty()
        && rules.near.is_empty()
        && rules.here_only.is_empty()
        && rules.there_only.is_empty()
        && rules.unplaced_here.is_empty()
        && rules.unplaced_there.is_empty()
    {
        lines.push("  rules   none on either path".to_string());
    } else {
        // The groups below are those of the models this column's walk and
        // that column's walk crossed: the card says whose.
        lines.push(format!("  rules, against {}", rules.against));
    }
    // A heading says how many rules the group holds and how many of them read
    // a table the value is built from, which come first.
    let heading = |name: &str, n: usize, on: usize| format!("  rules, {name}   {n}, {on} on the value's tables");
    let said_in_value = |side: &str, columns: &[SourceCol], trimmed: &mut bool| {
        if columns.is_empty() {
            String::new()
        } else {
            format!("   {side} in the value {}", said_list(columns, trimmed))
        }
    };
    if !rules.both.is_empty() {
        lines.push(heading("both sides", rules.both.len(), rules.both.iter().filter(|r| r.on_value_tables).count()));
        for r in rules.both.iter().take(LISTED) {
            let on = said_list(&r.sources, trimmed);
            lines.push(format!("    {} on {on}   here {}   there {}", ls::field(&r.clause), quoted(&r.here), quoted(&r.there)));
        }
        more(rules.both.len(), &mut lines, rules_cut);
    }
    if !rules.near.is_empty() {
        lines.push(heading("near", rules.near.len(), rules.near.iter().filter(|r| r.on_value_tables).count()));
        for r in rules.near.iter().take(LISTED) {
            let on = said_list(&r.sources, trimmed);
            let also = if r.here_also.is_empty() {
                format!("there also {}", said_list(&r.there_also, trimmed))
            } else {
                format!("here also {}", said_list(&r.here_also, trimmed))
            };
            // The there rule's columns are in the value of here, and the other way round.
            let marks = format!(
                "{}{}",
                said_in_value("here", &r.there_in_other_value, trimmed),
                said_in_value("there", &r.here_in_other_value, trimmed)
            );
            lines.push(format!(
                "    {} on {on}   {also}   here {}   there {}{marks}",
                ls::field(&r.clause),
                quoted(&r.here),
                quoted(&r.there)
            ));
        }
        more(rules.near.len(), &mut lines, rules_cut);
    }
    // A rule on one side only: the side whose value reads its columns is the other.
    for (name, group, other) in [("here only", &rules.here_only, "there"), ("there only", &rules.there_only, "here")] {
        if group.is_empty() {
            continue;
        }
        lines.push(heading(name, group.len(), group.iter().filter(|r| r.on_value_tables).count()));
        for r in group.iter().take(LISTED) {
            let on = said_list(&r.sources, trimmed);
            let text = quoted(if r.here.is_empty() { &r.there } else { &r.here });
            lines.push(format!("    {} on {on}   {text}{}", ls::field(&r.clause), said_in_value(other, &r.in_other_value, trimmed)));
        }
        more(group.len(), &mut lines, rules_cut);
    }
    for (side, group) in [("here", &rules.unplaced_here), ("there", &rules.unplaced_there)] {
        if group.is_empty() {
            continue;
        }
        lines.push(format!("  rules, {side} unplaced"));
        for u in group.iter().take(LISTED) {
            lines.push(format!("    {}   {}", ls::field(&u.clause), quoted(&u.texts)));
        }
        more(group.len(), &mut lines, rules_cut);
    }
    lines
}

/// The note for a pair that reads one table under two names: a table this
/// column reads that the other project lacks, while the other has the same
/// name plus a tail starting with `_`, or the name without such a tail. The tail
/// most tables share (the first alphabetically on a tie) is named as the flag
/// that reads them as one. Only a hint: folding is never a guess (0189).
fn suffix_hint(fp: &Fingerprint, there: &Places) -> Option<String> {
    let mut by_schema: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (schema, table) in there.by_place.keys() {
        by_schema.entry(schema).or_default().push(table);
    }
    let read: BTreeSet<(&str, &str)> = fp.value.keys().map(|s| (s.schema.as_str(), s.table.as_str())).collect();
    // By tail: the tables it would align, and whether the other project has it
    // on the name or lacks it.
    let mut tails: BTreeMap<&str, (BTreeSet<(&str, &str)>, bool, bool)> = BTreeMap::new();
    for &(schema, table) in &read {
        if there.contains(&(schema.to_string(), table.to_string())) {
            continue;
        }
        for other in by_schema.get(schema).into_iter().flatten() {
            let (tail, with) = match (other.strip_prefix(table), table.strip_prefix(other)) {
                (Some(tail), _) => (tail, true),
                (None, Some(tail)) => (tail, false),
                (None, None) => continue,
            };
            if tail.len() > 1 && tail.starts_with('_') {
                let slot = tails.entry(tail).or_default();
                slot.0.insert((schema, table));
                if with {
                    slot.1 = true;
                } else {
                    slot.2 = true;
                }
            }
        }
    }
    // Most tables first, then the alphabet: the map is in tail order and the
    // later of two equal counts does not replace the earlier.
    let mut best: Option<(&str, &(BTreeSet<(&str, &str)>, bool, bool))> = None;
    for (tail, found) in &tails {
        if best.is_none_or(|(_, b)| found.0.len() > b.0.len()) {
            best = Some((tail, found));
        }
    }
    let (tail, (tables, with, without)) = best?;
    let direction = match (with, without) {
        (true, true) => "with or without",
        (true, false) => "with",
        _ => "without",
    };
    let n = tables.len();
    let (count, verb) = if n == 1 { ("1 table".to_string(), "is") } else { (format!("{n} tables"), "are") };
    Some(format!(
        "note: {count} this column reads {verb} in the other project as the same name {direction} {}: --table-suffix {tail} reads them as one",
        tail.to_uppercase()
    ))
}

/// Compares the column `ask` names in `here` with the other project `there`,
/// and prints the card. The exit code, or the write that failed.
pub(crate) fn respond(
    here: &Graph, there: &Graph, ask: &Ask, output: Output, out: &mut impl Write, err: &mut impl Write,
) -> io::Result<i32> {
    let focus = match ls_column::focus(here, &ask.column) {
        Ok(at) => at,
        Err(why) => {
            writeln!(err, "error: {why}")?;
            return Ok(REFUSED);
        }
    };
    let with = match ask.with.as_deref().map(|spec| ls_column::focus(there, spec)) {
        None => None,
        Some(Ok(at)) => Some(at),
        Some(Err(why)) => {
            writeln!(err, "error: --with: {why}")?;
            return Ok(REFUSED);
        }
    };
    let (places_here, places_there) = (Places::new(here, &ask.table_suffix), Places::new(there, &ask.table_suffix));
    let (mut prints_here, mut prints_there) = (Prints::new(here, &places_here), Prints::new(there, &places_there));
    let own = prints_here.get(focus);
    if ask.table_suffix.is_empty() {
        if let Some(hint) = suffix_hint(&own, &places_there) {
            writeln!(err, "{hint}")?;
        }
    }
    if !places_here.by_place.keys().any(|k| places_there.contains(k)) {
        writeln!(
            err,
            "no shared source table: this project has {}, the other {}, and no table is in both",
            tables_word(places_here.by_place.len()),
            tables_word(places_there.by_place.len())
        )?;
        // A script that parses the JSON never meets an empty stdout.
        if output != Output::Json {
            return Ok(ANSWERED);
        }
    }

    let fp = Rc::new((*own).clone().with_depth(here, &places_here, focus, there, &places_there));
    let (picked, considered): (Vec<(ColRef, Option<(u32, u32)>)>, usize) = match with {
        Some(at) => (vec![(at, None)], 1),
        None => {
            let (found, considered) = candidates(&fp, there, &places_there);
            (found.into_iter().map(|c| (c.at, Some((c.hits, c.hops)))).collect(), considered)
        }
    };
    let mut compared: Vec<Compared> = picked.into_iter().map(|found| compare(&fp, found, prints_there.get(found.0))).collect();
    if with.is_none() {
        compared.retain(|c| c.shares > 0);
    }
    // By the share of the sources the two have together (exactly, as a
    // fraction), then the fewer edges from the sources, then the more sources
    // reaching both by one class (a copy against a copy before a copy against
    // a computed), then by name: the same pair of projects ranks the same on
    // every start (0055).
    let by_name = |c: &Compared| {
        let n = &there.nodes[c.at.node as usize];
        (n.name.clone(), n.id.clone(), n.columns[c.at.col as usize].name.clone())
    };
    // A column as deep as this one, in edges from the shared sources, before
    // one nearer or farther: a copy chain's twin is the same step of it.
    let apart = |c: &Compared| c.hops.map_or(0, |h| h.abs_diff(fp.depth));
    compared.sort_by(|a, b| {
        (b.shares * a.union)
            .cmp(&(a.shares * b.union))
            .then(apart(a).cmp(&apart(b)))
            .then(a.hops.cmp(&b.hops))
            .then(b.agree.cmp(&a.agree))
            .then_with(|| same_name(&fp.named, there, a.at).cmp(&same_name(&fp.named, there, b.at)))
            .then_with(|| by_name(a).cmp(&by_name(b)))
    });

    let (shared_here, shared_there) = (ls::shared_names(here), ls::shared_names(there));
    let rules = compared.first().map(|best| {
        let (h_in, t_in) = (here.cll.as_ref().is_some_and(|c| c.has_rules()), there.cll.as_ref().is_some_and(|c| c.has_rules()));
        // Both sides are read only when both can be: one without rules would
        // turn every rule of the other into one that is not applied there.
        let (side, other) = if h_in && t_in {
            (
                side_rules(&mut ValueSources::new(here, &places_here), &fp.models),
                side_rules(&mut ValueSources::new(there, &places_there), &best.print.models),
            )
        } else {
            (SideRules::default(), SideRules::default())
        };
        let mut r = rules_out(&side, &other, &fp, &best.print);
        r.against = name_of(there, &shared_there, best.at);
        r.here_in_cache = h_in;
        r.there_in_cache = t_in;
        r
    });

    let because = if fp.value.is_empty() {
        "none: it reads no source column"
    } else if !fp.value.keys().any(|s| places_there.contains(&(s.schema.clone(), s.table.clone()))) {
        "none: no source table it reads is in the other project"
    } else {
        "none: no column of the other project is built from those sources"
    };
    let card = Card {
        column: ls::field(ask.column.trim()),
        against: ls::field(&ask.against.as_ref().map_or_else(|| "the other project".to_string(), |p| p.display().to_string())),
        fingerprint: print_out(here, &shared_here, &fp),
        tables: tables_of(&fp, here, &places_here, there, &places_there),
        folded: FoldedOut {
            here: places_here.folded_among(&fp.sources).iter().map(table_said).collect(),
            there: compared
                .first()
                .map(|best| places_there.folded_among(&best.print.sources).iter().map(table_said).collect())
                .unwrap_or_default(),
        },
        candidates_considered: considered,
        matches: compared
            .iter()
            .map(|c| {
                let n = &there.nodes[c.at.node as usize];
                MatchOut {
                    name: name_of(there, &shared_there, c.at),
                    unique_id: n.id.clone(),
                    reached_from: c.reached,
                    hops: c.hops,
                    shares: c.shares,
                    of: fp.value.len(),
                    union: c.union,
                    missing: c.missing.clone(),
                    extra: c.extra.clone(),
                    fingerprint: print_out(there, &shared_there, &c.print),
                }
            })
            .collect(),
        rules,
        none_because: because,
        suffixed: !ask.table_suffix.is_empty(),
    };
    if output == Output::Json {
        serde_json::to_writer_pretty(&mut *out, &card)?;
        writeln!(out)?;
        return Ok(ANSWERED);
    }
    let (mut trimmed, mut rules_cut) = (false, false);
    for line in render(&card, &mut trimmed, &mut rules_cut) {
        writeln!(out, "{line}")?;
    }
    if trimmed {
        writeln!(err, "note: a list is cut at {LISTED} names and +N counts the rest; --output json lists them all")?;
    }
    if rules_cut {
        writeln!(err, "note: a group of rules is cut at {LISTED} lines and +N counts the rest; --output json lists them all")?;
    }
    // Why a side lists no rule, which the card says in a few words.
    if let Some(rules) = card.rules.as_ref() {
        for (side, in_cache, graph) in [("here", rules.here_in_cache, here), ("there", rules.there_in_cache, there)] {
            if !in_cache {
                writeln!(err, "note: rules, {side}: {}", ls_column::no_rules(&graph.meta.cll_file, &graph.meta.cll_source))?;
            }
        }
    }
    Ok(ANSWERED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collin::{RawColEdge, RawColLineage, RawPartial, RawRule, RawRuleColumn};
    use crate::manifest::RawManifest;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// A table a project reads: its unique_id, source, identifier, schema and
    /// database, as the manifest writes them.
    struct Src(&'static str, &'static str, &'static str, &'static str, &'static str);

    fn edge(from: &str, from_col: &str, to: &str, to_col: &str, kind: &str) -> RawColEdge {
        RawColEdge { from: from.into(), from_col: from_col.into(), to: to.into(), to_col: to_col.into(), kind: kind.into() }
    }

    fn rule(node: &str, clause: &str, text: &str, cut: bool, columns: &[(&str, &str)]) -> RawRule {
        RawRule {
            node: node.into(),
            clause: clause.into(),
            text: text.into(),
            cut,
            columns: columns.iter().map(|&(node, column)| RawRuleColumn { node: node.into(), column: column.into() }).collect(),
        }
    }

    fn gap(node: &str, column: &str, reason: &str, name: &str) -> RawPartial {
        RawPartial { node: node.into(), column: column.into(), reason: reason.into(), name: name.into() }
    }

    /// A project of sources, models and seeds named by unique_id, with collin's
    /// edges, rules and gaps merged in.
    fn project(
        sources: &[Src], models: &[String], seeds: &[&str], edges: Vec<RawColEdge>, rules: Vec<RawRule>, partial: Vec<RawPartial>,
    ) -> Graph {
        project_with(sources, models, seeds, edges, rules, partial, Vec::new())
    }

    /// `project`, with the columns collin says the SQL sets from no column.
    fn project_with(
        sources: &[Src], models: &[String], seeds: &[&str], edges: Vec<RawColEdge>, rules: Vec<RawRule>, partial: Vec<RawPartial>,
        roots: Vec<crate::collin::RawRoot>,
    ) -> Graph {
        let named = |id: &str| id.rsplit('.').next().unwrap().to_string();
        let package = |id: &str| id.split('.').nth(1).unwrap().to_string();
        let mut nodes = serde_json::Map::new();
        for (kind, id) in models.iter().map(|m| ("model", m.as_str())).chain(seeds.iter().map(|s| ("seed", *s))) {
            nodes.insert(
                id.to_string(),
                json!({ "name": named(id), "resource_type": kind, "package_name": package(id), "original_file_path": format!("{kind}s/{}.sql", named(id)) }),
            );
        }
        let mut table = serde_json::Map::new();
        for Src(id, source, identifier, schema, database) in sources {
            table.insert(
                id.to_string(),
                json!({ "name": identifier.to_lowercase(), "source_name": source, "resource_type": "source", "package_name": package(id),
                        "identifier": identifier, "schema": schema, "database": database, "original_file_path": "models/sources.yml" }),
            );
        }
        let raw: RawManifest = serde_json::from_value(json!({
            "metadata": { "dbt_version": "1.11.2", "adapter_type": "snowflake" },
            "nodes": nodes, "sources": table, "child_map": {}, "parent_map": {}
        }))
        .unwrap();
        let mut g = Graph::build(raw, Path::new("manifest.json"), 0, 0);
        g.merge_col_lineage(RawColLineage { version: 1, source: "collin".into(), edges, rules, partial, roots, ..Default::default() }, 1);
        g
    }

    /// The places of a project read as they are, no suffix cut.
    fn places(g: &Graph) -> Places {
        Places::new(g, &[])
    }

    /// `fingerprint` with the places read as they are.
    fn fingerprint(g: &Graph, c: ColRef) -> Fingerprint {
        super::fingerprint(g, &places(g), c)
    }

    fn names(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    const ORDERS: &str = "source.shop.raw.orders";
    const PAYMENTS: &str = "source.shop.raw.payments";

    /// raw.orders.amount (a transform) and raw.payments.amount (a copy) make
    /// `orders.amount`; raw.orders.status filters the rows; the seed alone
    /// makes `orders.region`. Three rules, one of them reading a table no node
    /// owns.
    fn here() -> Graph {
        project(
            &[
                Src(ORDERS, "raw", "orders", "RAW", "DEV_DB"),
                Src(PAYMENTS, "raw", "payments", "RAW", "DEV_DB"),
                Src("source.shop.raw.customers", "raw", "customers", "RAW", "DEV_DB"),
            ],
            &names(&["model.shop.stg_orders", "model.shop.stg_payments", "model.shop.orders"]),
            &["seed.shop.country_codes"],
            vec![
                edge(ORDERS, "amount", "model.shop.stg_orders", "amount", "transform"),
                edge(ORDERS, "status", "model.shop.stg_orders", "amount", "filter"),
                edge(PAYMENTS, "amount", "model.shop.stg_payments", "amount", "passthrough"),
                edge("model.shop.stg_orders", "amount", "model.shop.orders", "amount", "rename"),
                edge("model.shop.stg_payments", "amount", "model.shop.orders", "amount", "passthrough"),
                edge("seed.shop.country_codes", "code", "model.shop.orders", "region", "passthrough"),
            ],
            vec![
                rule("model.shop.stg_orders", "WHERE", "status <> 'cancelled'", false, &[(ORDERS, "status")]),
                rule(
                    "model.shop.orders",
                    "QUALIFY",
                    "row_number() over (partition by id order by updated_at desc) = 1",
                    false,
                    &[(ORDERS, "id"), (ORDERS, "updated_at")],
                ),
                rule("model.shop.orders", "JOIN", "o.customer_id = c.id", false, &[("rel:RAW.PUBLIC.CUSTOMERS", "id")]),
            ],
            Vec::new(),
        )
    }

    const LEGACY_ORDERS: &str = "source.legacy.raw.orders";
    const LEGACY_PAYMENTS: &str = "source.legacy.raw.payments";

    /// The other project reads the same tables under another database and
    /// another case, and builds `fct_orders.amount` from one source column
    /// more than `orders.amount` has, and `fct_orders.gross` from one less.
    fn there() -> Graph {
        project(
            &[Src(LEGACY_ORDERS, "raw", "Orders", "raw", "PROD_DB"), Src(LEGACY_PAYMENTS, "raw", "PAYMENTS", "Raw", "PROD_DB")],
            &names(&["model.legacy.fct_orders"]),
            &[],
            vec![
                edge(LEGACY_ORDERS, "amount", "model.legacy.fct_orders", "amount", "transform"),
                edge(LEGACY_PAYMENTS, "amount", "model.legacy.fct_orders", "amount", "rename"),
                edge(LEGACY_ORDERS, "tax", "model.legacy.fct_orders", "amount", "transform"),
                edge(LEGACY_ORDERS, "amount", "model.legacy.fct_orders", "gross", "aggregate"),
            ],
            vec![
                rule("model.legacy.fct_orders", "WHERE", "o.status != 'cancelled'", false, &[(LEGACY_ORDERS, "status")]),
                rule("model.legacy.fct_orders", "WHERE", "deleted = 0", false, &[(LEGACY_ORDERS, "deleted")]),
            ],
            Vec::new(),
        )
    }

    fn ask(column: &str) -> Ask {
        Ask {
            column: column.into(),
            up: 0,
            down: 0,
            stop_at: Vec::new(),
            tool: None,
            cache: None,
            indirect: false,
            produce: None,
            rules: false,
            casts: false,
            against: Some(PathBuf::from("../legacy")),
            with: None,
            table_suffix: Vec::new(),
        }
    }

    fn run(here: &Graph, there: &Graph, a: &Ask, output: Output) -> (String, String, i32) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = respond(here, there, a, output, &mut out, &mut err).unwrap();
        (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap(), code)
    }

    fn at(g: &Graph, node: &str, column: &str) -> ColRef {
        let n = g.index[node];
        ColRef { node: n, col: g.col_slot(n, column).unwrap() }
    }

    fn source(schema: &str, table: &str, column: &str) -> SourceCol {
        SourceCol { schema: schema.into(), table: table.into(), column: column.into() }
    }

    /// The whole card for the pair above: both values and the row source, the
    /// databases that differ, the two matches ranked, and every group of rules.
    #[test]
    fn a_column_is_set_beside_the_column_built_from_the_same_sources() {
        let (out, err, code) = run(&here(), &there(), &ask("orders.amount"), Output::Name);
        assert_eq!(code, ANSWERED, "{err}");
        assert_eq!(
            out,
            "orders.amount  against ../legacy\n\
             \x20 sources, value   RAW.ORDERS.AMOUNT computed, RAW.PAYMENTS.AMOUNT copy\n\
             \x20 sources, rows    RAW.ORDERS.STATUS\n\
             \x20 databases   RAW.ORDERS, RAW.PAYMENTS   here DEV_DB   there PROD_DB\n\
             \x20 matches\n\
             \x20   fct_orders.amount   shares 2 of 2   missing none   extra RAW.ORDERS.TAX\n\
             \x20   fct_orders.gross   shares 1 of 2   missing RAW.PAYMENTS.AMOUNT   extra none\n\
             \x20 rules, against fct_orders.amount\n\
             \x20 rules, both sides   1, 1 on the value's tables\n\
             \x20   WHERE on RAW.ORDERS.STATUS   here `status <> 'cancelled'`   there `o.status != 'cancelled'`\n\
             \x20 rules, here only   1, 1 on the value's tables\n\
             \x20   QUALIFY on RAW.ORDERS.ID, RAW.ORDERS.UPDATED_AT   `row_number() over (partition by id order by updated_at desc) = 1`\n\
             \x20 rules, there only   1, 1 on the value's tables\n\
             \x20   WHERE on RAW.ORDERS.DELETED   `deleted = 0`\n\
             \x20 rules, here unplaced\n\
             \x20   JOIN   `o.customer_id = c.id`\n"
        );
        assert_eq!(err, "");
        // Name and compact print the same card.
        assert_eq!(run(&here(), &there(), &ask("orders.amount"), Output::Compact).0, out);
    }

    #[test]
    fn a_fingerprint_keeps_the_strongest_role_and_sets_row_sources_apart() {
        let g = here();
        let fp = fingerprint(&g, at(&g, "model.shop.orders", "amount"));
        assert_eq!(
            fp.value.iter().map(|(s, c)| (s.said(), *c)).collect::<Vec<_>>(),
            [("RAW.ORDERS.AMOUNT".to_string(), Class::Computed), ("RAW.PAYMENTS.AMOUNT".to_string(), Class::Copy)]
        );
        assert_eq!(fp.rows.iter().map(SourceCol::said).collect::<Vec<_>>(), ["RAW.ORDERS.STATUS"]);
        assert!(fp.not_shared.is_empty() && !fp.partial);
        // The nodes it crossed, for their rules.
        assert!(fp.models.contains(&g.index["model.shop.stg_orders"]) && !fp.models.contains(&g.index["seed.shop.country_codes"]));

        // A hash beats a transform on another path to the same source column,
        // a column read both ways is a value and not a row, and a cycle ends.
        let g = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "DEV_DB")],
            &names(&["model.shop.a", "model.shop.b", "model.shop.c"]),
            &[],
            vec![
                edge(ORDERS, "id", "model.shop.a", "id", "transform"),
                edge(ORDERS, "id", "model.shop.b", "id", "hash"),
                edge("model.shop.a", "id", "model.shop.c", "key", "passthrough"),
                edge("model.shop.b", "id", "model.shop.c", "key", "cast"),
                edge(ORDERS, "id", "model.shop.c", "key", "filter"),
                edge("model.shop.c", "key", "model.shop.a", "id", "passthrough"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let fp = fingerprint(&g, at(&g, "model.shop.c", "key"));
        assert_eq!(fp.value.get(&source("raw", "orders", "id")), Some(&Class::Hashed));
        assert!(fp.rows.is_empty(), "read as a value too: {:?}", fp.rows);
    }

    #[test]
    fn the_database_and_the_case_of_a_table_do_not_tell_two_tables_apart() {
        let (h, t) = (here(), there());
        assert_eq!(h.nodes[h.index[ORDERS] as usize].place(), t.nodes[t.index[LEGACY_ORDERS] as usize].place());
        assert_eq!(h.nodes[h.index[PAYMENTS] as usize].place(), ("raw".to_string(), "payments".to_string()));
        assert_eq!(t.nodes[t.index[LEGACY_PAYMENTS] as usize].place(), ("raw".to_string(), "payments".to_string()));
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(out.contains("fct_orders.amount   shares 2 of 2"), "{out}");
    }

    #[test]
    fn with_names_the_pair_and_a_name_the_other_project_lacks_is_refused_with_its_nearest() {
        let a = Ask { with: Some("fct_orders.gross".into()), ..ask("orders.amount") };
        let (out, _, code) = run(&here(), &there(), &a, Output::Name);
        assert_eq!(code, ANSWERED);
        assert!(out.contains("  matches\n    fct_orders.gross   shares 1 of 2   missing RAW.PAYMENTS.AMOUNT   extra none\n"), "{out}");
        assert!(!out.contains("fct_orders.amount"), "{out}");
        // The rules are said to be set against the column named.
        assert!(out.contains("  rules, against fct_orders.gross\n"), "{out}");
        // A pair that shares nothing is still the pair asked for.
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.o"]),
            &[],
            vec![edge(ORDERS, "x", "model.shop.o", "x", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let a = Ask { with: Some("fct_orders.gross".into()), ..ask("o.x") };
        let (out, _, _) = run(&h, &there(), &a, Output::Name);
        assert!(out.contains("fct_orders.gross   shares 0 of 1   missing RAW.ORDERS.X   extra RAW.ORDERS.AMOUNT"), "{out}");

        let a = Ask { with: Some("fct_order.amount".into()), ..ask("orders.amount") };
        let (out, err, code) = run(&here(), &there(), &a, Output::Name);
        assert_eq!((out.as_str(), code), ("", REFUSED));
        assert!(err.starts_with("error: --with: ") && err.contains("did you mean fct_orders"), "{err}");
        let a = Ask { with: Some("fct_orders.nope".into()), ..ask("orders.amount") };
        let (_, err, code) = run(&here(), &there(), &a, Output::Name);
        assert_eq!(code, REFUSED);
        assert!(err.contains("fct_orders has no column nope: those with an edge are amount, gross"), "{err}");
        // This project's own column is refused as `--column` refuses.
        let (_, err, code) = run(&here(), &there(), &ask("orders.nope"), Output::Name);
        assert_eq!(code, REFUSED);
        assert!(err.starts_with("error: orders has no column nope"), "{err}");
    }

    #[test]
    fn a_side_without_rules_says_so_and_nothing_is_set_against_it() {
        let no_rules = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "PROD_DB")],
            &names(&["model.legacy.fct_orders"]),
            &[],
            vec![edge(LEGACY_ORDERS, "amount", "model.legacy.fct_orders", "amount", "transform")],
            Vec::new(),
            Vec::new(),
        );
        let (out, err, _) = run(&here(), &no_rules, &ask("orders.amount"), Output::Name);
        assert!(out.ends_with("  rules, there   no rules in the cache\n"), "{out}");
        assert!(
            err.contains("note: rules, there: no rules in this cache: it was written by a collin before 0.11.0, or without --indirect"),
            "{err}"
        );
        assert!(!out.contains("rules, here only") && !out.contains("rules, both"), "{out}");
        let (out, _, _) = run(&no_rules, &no_rules, &ask("fct_orders.amount"), Output::Name);
        assert!(out.ends_with("  rules, here   no rules in the cache\n  rules, there   no rules in the cache\n"), "{out}");
        // Rules on both sides, none on the path of this column.
        let quiet = |id: &'static str| {
            project(
                &[Src(id, "raw", "orders", "raw", "D")],
                &names(&["model.x.m", "model.x.other"]),
                &[],
                vec![edge(id, "amount", "model.x.m", "amount", "rename")],
                vec![rule("model.x.other", "WHERE", "1 = 1", false, &[])],
                Vec::new(),
            )
        };
        let (out, _, _) = run(&quiet("source.x.raw.orders"), &quiet("source.y.raw.orders"), &ask("m.amount"), Output::Name);
        assert!(out.ends_with("  rules   none on either path\n"), "{out}");
    }

    #[test]
    fn a_rule_reading_a_models_column_is_set_by_that_columns_sources_and_a_cut_text_says_so() {
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.stg", "model.shop.orders"]),
            &[],
            vec![
                edge(ORDERS, "amount", "model.shop.stg", "amount", "rename"),
                edge("model.shop.stg", "amount", "model.shop.orders", "amount", "rename"),
            ],
            vec![rule("model.shop.orders", "HAVING", "sum(stg.amount) > 0 and many more terms", true, &[("model.shop.stg", "amount")])],
            Vec::new(),
        );
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "RAW", "D2")],
            &names(&["model.legacy.fct"]),
            &[],
            vec![edge(LEGACY_ORDERS, "amount", "model.legacy.fct", "amount", "rename")],
            vec![rule("model.legacy.fct", "HAVING", "sum(amount) > 0", false, &[(LEGACY_ORDERS, "amount")])],
            Vec::new(),
        );
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(
            out.ends_with("  rules, both sides   1, 1 on the value's tables\n    HAVING on RAW.ORDERS.AMOUNT   here `sum(stg.amount) > 0 and many more terms (cut)`   there `sum(amount) > 0`\n"),
            "{out}"
        );
    }

    #[test]
    fn a_seed_is_not_a_shared_source_and_a_column_with_only_those_lists_no_match() {
        let (out, _, code) = run(&here(), &there(), &ask("orders.region"), Output::Name);
        assert_eq!(code, ANSWERED);
        assert_eq!(
            out,
            "orders.region  against ../legacy\n  sources, value   none\n  not a shared source   country_codes.code\n  matches   none: it reads no source column\n"
        );
        // Sources the other project does not read: a different reason.
        let other = project(
            &[Src("source.legacy.erp.invoices", "erp", "invoices", "ERP", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge("source.legacy.erp.invoices", "a", "model.legacy.m", "a", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let places = places(&other);
        let (_, considered) = candidates(&fingerprint(&here(), at(&here(), "model.shop.orders", "amount")), &other, &places);
        assert_eq!(considered, 0);
    }

    #[test]
    fn no_shared_table_ends_on_one_line_of_stderr_and_exit_zero() {
        let other = project(
            &[Src("source.legacy.erp.invoices", "erp", "invoices", "ERP", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge("source.legacy.erp.invoices", "a", "model.legacy.m", "a", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (out, err, code) = run(&here(), &other, &ask("orders.amount"), Output::Name);
        assert_eq!((out.as_str(), code), ("", ANSWERED));
        assert_eq!(err, "no shared source table: this project has 3 source tables, the other 1 source table, and no table is in both\n");
        // JSON is an object either way.
        let (out, _, code) = run(&here(), &other, &ask("orders.amount"), Output::Json);
        assert_eq!(code, ANSWERED);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["matches"], json!([]));
    }

    #[test]
    fn a_column_collin_traced_in_part_is_marked_and_a_capped_chain_is_not() {
        let with = |gaps: Vec<RawPartial>| {
            project(
                &[Src(ORDERS, "raw", "orders", "RAW", "D")],
                &names(&["model.shop.stg", "model.shop.orders"]),
                &[],
                vec![
                    edge(ORDERS, "amount", "model.shop.stg", "amount", "rename"),
                    edge("model.shop.stg", "amount", "model.shop.orders", "amount", "rename"),
                ],
                Vec::new(),
                gaps,
            )
        };
        let g = with(vec![gap("model.shop.stg", "amount", "name_unresolved", "tax")]);
        let (out, _, _) = run(&g, &there(), &ask("orders.amount"), Output::Name);
        assert!(out.contains("  sources, value   RAW.ORDERS.AMOUNT copy (partial)\n"), "{out}");
        let g = with(vec![gap("model.shop.stg", "amount", "steps_capped", "amount")]);
        let (out, _, _) = run(&g, &there(), &ask("orders.amount"), Output::Name);
        assert!(out.contains("  sources, value   RAW.ORDERS.AMOUNT copy\n"), "{out}");
    }

    /// Twenty-five columns of the other project are built from the source, and
    /// the same share: twenty are fingerprinted, by name, and all are counted.
    #[test]
    fn past_twenty_candidates_twenty_are_fingerprinted_and_all_are_counted() {
        let models: Vec<String> = (0..25).map(|i| format!("model.legacy.m{i:02}")).collect();
        let edges = models.iter().map(|m| edge(LEGACY_ORDERS, "amount", m, "amount", "rename")).collect();
        let t = project(&[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")], &models, &[], edges, Vec::new(), Vec::new());
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Json);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["candidates_considered"], 25);
        let found: Vec<&str> = v["matches"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        assert_eq!(found.len(), 20);
        assert_eq!((found[0], found[19]), ("m00.amount", "m19.amount"));
        // The card prints five.
        let (text, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert_eq!(text.lines().filter(|l| l.contains("shares 1 of 1")).count(), PRINTED);
    }

    #[test]
    fn a_fingerprint_is_walked_once_however_often_it_is_asked() {
        let g = here();
        let at_rest = places(&g);
        let mut prints = Prints::new(&g, &at_rest);
        let c = at(&g, "model.shop.orders", "amount");
        let (a, b) = (prints.get(c), prints.get(c));
        assert!(Rc::ptr_eq(&a, &b));
        assert_eq!(prints.walks, 1);
        // Two rules reading one column of a model share its walk.
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.stg", "model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.stg", "amount", "rename")],
            vec![
                rule("model.shop.orders", "WHERE", "stg.amount > 0", false, &[("model.shop.stg", "amount")]),
                rule("model.shop.orders", "HAVING", "sum(stg.amount) > 0", false, &[("model.shop.stg", "amount")]),
            ],
            Vec::new(),
        );
        let at_rest = places(&h);
        let mut values = ValueSources::new(&h, &at_rest);
        let only: BTreeSet<u32> = [h.index["model.shop.orders"]].into_iter().collect();
        let rules = side_rules(&mut values, &only);
        assert_eq!(rules.placed.len(), 2);
        assert_eq!(values.walks, 1);
    }

    /// The value sources of every column of `g` are those of its fingerprint,
    /// on a graph with a cycle, a row edge, a generated column and a column
    /// shared by two paths.
    #[test]
    fn the_memoised_value_sources_are_the_fingerprints_value_sources() {
        let mut g = here();
        let at_rest = places(&g);
        let mut values = ValueSources::new(&g, &at_rest);
        let mut checked = 0;
        for (n, node) in g.nodes.iter().enumerate() {
            for col in 0..node.columns.len() {
                let c = ColRef { node: n as u32, col: col as u32 };
                let want: BTreeSet<SourceCol> = fingerprint(&g, c).value.keys().cloned().collect();
                let got: BTreeSet<SourceCol> = values.get(c).iter().map(|&s| source_col(&g, &at_rest, s)).collect();
                assert_eq!(got, want, "{}.{}", node.id, node.columns[col].name);
                checked += 1;
            }
        }
        assert!(checked > 5);
        // A cycle of value edges, one column read twice, a filter above one
        // of them, and a source read by two declarations of one table.
        let id = "source.shop.raw.orders";
        g = project(
            &[Src(id, "raw", "orders", "RAW", "D"), Src("source.shop.raw.orders2", "raw", "orders", "RAW", "D")],
            &names(&["model.shop.a", "model.shop.b", "model.shop.c"]),
            &[],
            vec![
                edge(id, "x", "model.shop.a", "x", "rename"),
                edge("source.shop.raw.orders2", "y", "model.shop.a", "x", "transform"),
                edge("model.shop.b", "x", "model.shop.a", "x", "rename"),
                edge("model.shop.a", "x", "model.shop.b", "x", "rename"),
                edge("model.shop.a", "x", "model.shop.c", "x", "rename"),
                edge("model.shop.b", "x", "model.shop.c", "x", "rename"),
                edge(id, "z", "model.shop.c", "x", "filter"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let at_rest = places(&g);
        let mut values = ValueSources::new(&g, &at_rest);
        for node in ["model.shop.c", "model.shop.b", "model.shop.a"] {
            let c = at(&g, node, "x");
            let want: BTreeSet<SourceCol> = fingerprint(&g, c).value.keys().cloned().collect();
            let got: BTreeSet<SourceCol> = values.get(c).iter().map(|&s| source_col(&g, &at_rest, s)).collect();
            assert_eq!(got, want, "{node}");
            assert_eq!(got.len(), 2, "{node}: {got:?}");
        }
        // The filter's column is no value source.
        assert!(!values.get(at(&g, "model.shop.c", "x")).iter().any(|&s| source_col(&g, &at_rest, s).column == "z"));
    }

    /// The groups hold fifteen rules each, so twelve are printed and `+3` counts
    /// the rest; JSON keeps every one.
    #[test]
    fn a_group_of_rules_is_cut_at_twelve_with_a_count_and_stderr_says_so() {
        let rules = |node: &'static str, id: &'static str| -> Vec<RawRule> {
            (0..15).map(|i| rule(node, "WHERE", &format!("c{i:02} > 0"), false, &[(id, &format!("c{i:02}"))])).collect()
        };
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            rules("model.shop.orders", ORDERS),
            Vec::new(),
        );
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")],
            &names(&["model.legacy.fct"]),
            &[],
            vec![edge(LEGACY_ORDERS, "amount", "model.legacy.fct", "amount", "rename")],
            rules("model.legacy.fct", LEGACY_ORDERS),
            Vec::new(),
        );
        let (out, err, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        let rule_lines =
            out.lines().skip_while(|l| !l.starts_with("  rules, both sides")).skip(1).take_while(|l| l.starts_with("    ")).count();
        assert_eq!(rule_lines, LISTED + 1, "{out}");
        assert!(out.contains("\n    +3\n"), "{out}");
        assert!(err.contains("a group of rules is cut at 12 lines") && err.contains("--output json"), "{err}");
        let (out, err, _) = run(&h, &t, &ask("orders.amount"), Output::Json);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["rules"]["both"].as_array().unwrap().len(), 15);
        assert!(!err.contains("a group of rules"), "{err}");
        // Fifteen on one side only are cut the same way.
        let (out, _, _) = run(&h, &there(), &ask("orders.amount"), Output::Name);
        assert!(out.contains("  rules, here only   15, 15 on the value's tables\n") && out.contains("\n    +3\n"), "{out}");
    }

    /// A gap met only above a filter says nothing of the sources the value is
    /// built from, so the value line does not carry it; one on the value path does.
    #[test]
    fn a_gap_met_only_through_a_filter_does_not_mark_the_value_line() {
        let build = |gap_at: &str, column: &str| {
            project(
                &[Src(ORDERS, "raw", "orders", "RAW", "D")],
                &names(&["model.shop.flt", "model.shop.orders"]),
                &[],
                vec![
                    edge(ORDERS, "amount", "model.shop.orders", "amount", "rename"),
                    edge("model.shop.flt", "status", "model.shop.orders", "amount", "filter"),
                    edge(ORDERS, "status", "model.shop.flt", "status", "inferred"),
                ],
                Vec::new(),
                vec![gap(gap_at, column, "name_unresolved", "tax")],
            )
        };
        let (out, _, _) = run(&build("model.shop.flt", "status"), &there(), &ask("orders.amount"), Output::Name);
        assert!(out.contains("  sources, value   RAW.ORDERS.AMOUNT copy\n"), "{out}");
        let g = build("model.shop.flt", "status");
        let fp = fingerprint(&g, at(&g, "model.shop.orders", "amount"));
        assert!(!fp.partial && !fp.inferred && fp.models.contains(&g.index["model.shop.flt"]));
        // A gap on the value path still marks it.
        let g = build("model.shop.orders", "amount");
        let fp = fingerprint(&g, at(&g, "model.shop.orders", "amount"));
        assert!(fp.partial);
    }

    /// Two declarations of one table are one source: a column they both reach
    /// is reached from it once.
    #[test]
    fn two_declarations_of_one_source_table_count_once_in_the_hits() {
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D"), Src("source.legacy.other.orders", "other", "orders", "raw", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![
                edge(LEGACY_ORDERS, "amount", "model.legacy.m", "amount", "rename"),
                edge("source.legacy.other.orders", "amount", "model.legacy.m", "amount", "rename"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let fp = fingerprint(&h, at(&h, "model.shop.orders", "amount"));
        let (found, _) = candidates(&fp, &t, &places(&t));
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].hits, found[0].hops), (1, 1));
    }

    /// In a copy chain on both sides each column's twin is the same step of
    /// the other chain, not the step nearest the sources.
    #[test]
    fn in_a_copy_chain_a_column_is_set_beside_the_same_step_of_the_other_chain() {
        let chain = |pkg: &str, id: &'static str, table: &'static str| {
            let m = |n: &str| format!("model.{pkg}.{n}");
            project(
                &[Src(id, "raw", table, "RAW", "D")],
                &[m("stg"), m("int"), m("fct")],
                &[],
                vec![
                    edge(id, "amount", &m("stg"), "amount", "rename"),
                    edge(&m("stg"), "amount", &m("int"), "amount", "rename"),
                    edge(&m("int"), "amount", &m("fct"), "amount", "rename"),
                ],
                vec![
                    rule(&m("stg"), "WHERE", "amount > 0", false, &[(id, "amount")]),
                    rule(&m("int"), "WHERE", "amount < 100", false, &[(&m("stg"), "amount")]),
                    rule(&m("fct"), "WHERE", "amount <> 7", false, &[(&m("int"), "amount")]),
                ],
                Vec::new(),
            )
        };
        let (h, t) = (chain("shop", ORDERS, "orders"), chain("legacy", LEGACY_ORDERS, "orders"));
        for column in ["stg.amount", "int.amount", "fct.amount"] {
            let (out, _, _) = run(&h, &t, &ask(column), Output::Json);
            let v: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["matches"][0]["name"], column, "{out}");
            // Every rule the twin also applies is on both sides.
            assert_eq!(v["rules"]["here_only"], json!([]), "{column}: {out}");
        }
        // The shortlist keeps the twin when twenty columns sit nearer the sources.
        let (out, _, _) = run(&h, &t, &ask("fct.amount"), Output::Name);
        assert!(out.contains("\n    fct.amount   shares 1 of 1"), "{out}");
    }

    /// A source only this project reads, nearer the column than the shared
    /// one, does not shorten the depth the twin is looked for at.
    #[test]
    fn a_nearer_source_the_other_project_lacks_keeps_the_twin_in_a_copy_chain() {
        let chain = |pkg: &str, id: &'static str, extra: bool| {
            let m = |n: &str| format!("model.{pkg}.{n}");
            let mut srcs = vec![Src(id, "raw", "orders", "RAW", "D")];
            let mut edges = vec![
                edge(id, "amount", &m("stg"), "amount", "rename"),
                edge(&m("stg"), "amount", &m("int"), "amount", "rename"),
                edge(&m("int"), "amount", &m("fct"), "amount", "rename"),
            ];
            if extra {
                srcs.push(Src("source.shop.raw.fx", "raw", "fx", "RAW", "D"));
                edges.push(edge("source.shop.raw.fx", "rate", &m("fct"), "amount", "transform"));
            }
            project(&srcs, &[m("stg"), m("int"), m("fct")], &[], edges, Vec::new(), Vec::new())
        };
        let (h, t) = (chain("shop", ORDERS, true), chain("legacy", LEGACY_ORDERS, false));
        let (out, _, _) = run(&h, &t, &ask("fct.amount"), Output::Name);
        assert!(out.contains("  matches\n    fct.amount "), "{out}");
        let focus = at(&h, "model.shop.fct", "amount");
        let depth = fingerprint(&h, focus).with_depth(&h, &places(&h), focus, &t, &places(&t)).depth;
        assert_eq!(depth, 3);
    }

    /// Candidates the lineage cannot tell apart go by name: the column named as
    /// this one, then the model too, though the alphabet would put another first.
    #[test]
    fn candidates_the_lineage_cannot_tell_apart_go_to_the_one_named_alike() {
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let mut models = names(&["model.legacy.a_orders", "model.legacy.orders", "model.legacy.b_orders"]);
        let mut edges: Vec<RawColEdge> = Vec::new();
        for m in &models {
            for column in ["a_amount", "amount"] {
                edges.push(edge(LEGACY_ORDERS, "amount", m, column, "rename"));
            }
        }
        models.push("model.legacy.c".into());
        let t = project(&[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")], &models, &[], edges, Vec::new(), Vec::new());
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Json);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let found: Vec<&str> = v["matches"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap()).collect();
        // The same column in the same model first, then the same column
        // elsewhere, then the rest by the alphabet.
        assert_eq!(found[..4], ["orders.amount", "a_orders.amount", "b_orders.amount", "a_orders.a_amount"], "{found:?}");
    }

    #[test]
    fn with_naming_a_pair_with_no_shared_table_says_so_on_stderr() {
        let other = project(
            &[Src("source.legacy.erp.invoices", "erp", "invoices", "ERP", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge("source.legacy.erp.invoices", "a", "model.legacy.m", "a", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let a = Ask { with: Some("m.a".into()), ..ask("orders.amount") };
        let (out, err, code) = run(&here(), &other, &a, Output::Name);
        assert_eq!((out.as_str(), code), ("", ANSWERED));
        assert!(err.starts_with("no shared source table: "), "{err}");
    }

    #[test]
    fn the_json_is_the_raw_copy_with_one_shape() {
        let (out, _, code) = run(&here(), &there(), &ask("orders.amount"), Output::Json);
        assert_eq!(code, ANSWERED);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["against", "candidates_considered", "column", "fingerprint", "folded", "matches", "rules", "tables"]);
        assert_eq!(v["column"], "orders.amount");
        assert_eq!(v["against"], "../legacy");
        assert_eq!(
            v["fingerprint"],
            json!({
                "value": [
                    { "source": { "schema": "raw", "table": "orders", "column": "amount" }, "class": "computed" },
                    { "source": { "schema": "raw", "table": "payments", "column": "amount" }, "class": "copy" },
                ],
                "rows": [{ "schema": "raw", "table": "orders", "column": "status" }],
                "not_shared": [],
                "partial": false,
                "inferred": false,
            })
        );
        assert_eq!(v["tables"][0], json!({ "schema": "raw", "table": "orders", "here": "DEV_DB", "there": "PROD_DB" }));
        assert_eq!(v["candidates_considered"], 2);
        let best = &v["matches"][0];
        assert_eq!((best["name"].as_str(), best["unique_id"].as_str()), (Some("fct_orders.amount"), Some("model.legacy.fct_orders")));
        assert_eq!((&best["shares"], &best["of"], &best["union"], &best["reached_from"]), (&json!(2), &json!(2), &json!(3), &json!(2)));
        assert_eq!(best["extra"], json!([{ "schema": "raw", "table": "orders", "column": "tax" }]));
        assert_eq!(best["fingerprint"]["value"][0]["class"], "computed");
        let rules = &v["rules"];
        assert_eq!(
            (rules["against"].as_str(), &rules["here_in_cache"], &rules["there_in_cache"]),
            (Some("fct_orders.amount"), &json!(true), &json!(true))
        );
        assert_eq!(rules["both"][0]["clause"], "WHERE");
        assert_eq!(rules["both"][0]["here"], json!([{ "text": "status <> 'cancelled'", "cut": false }]));
        assert_eq!(rules["there_only"][0]["sources"], json!([{ "schema": "raw", "table": "orders", "column": "deleted" }]));
        assert_eq!(rules["unplaced_here"][0]["clause"], "JOIN");
        // What reads the value's tables is marked, the near group is there and empty,
        // and a filter nothing computes with carries no mark.
        assert_eq!((&rules["both"][0]["on_value_tables"], &rules["there_only"][0]["on_value_tables"]), (&json!(true), &json!(true)));
        assert_eq!(rules["near"], json!([]));
        assert!(rules["there_only"][0].get("in_other_value").is_none());
        assert_eq!(v["folded"], json!({ "here": [], "there": [] }));
        // `--with` leaves the search's count out.
        let a = Ask { with: Some("fct_orders.gross".into()), ..ask("orders.amount") };
        let v: serde_json::Value = serde_json::from_str(&run(&here(), &there(), &a, Output::Json).0).unwrap();
        assert!(v["matches"][0].get("reached_from").is_none());
        assert_eq!(v["candidates_considered"], 1);
    }

    #[test]
    fn a_long_list_is_cut_with_a_count_and_stderr_says_where_the_rest_is() {
        let models = names(&["model.shop.wide"]);
        let edges = (0..15).map(|i| edge(ORDERS, &format!("c{i:02}"), "model.shop.wide", "total", "transform")).collect();
        let h = project(&[Src(ORDERS, "raw", "orders", "RAW", "D")], &models, &[], edges, Vec::new(), Vec::new());
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge(LEGACY_ORDERS, "c00", "model.legacy.m", "x", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (out, err, _) = run(&h, &t, &ask("wide.total"), Output::Name);
        assert!(out.contains("RAW.ORDERS.C11 computed, +3\n"), "{out}");
        assert!(err.contains("a list is cut at 12 names") && err.contains("--output json"), "{err}");
    }

    /// Twenty-five aggregates sit downstream of the column built straight from
    /// the source, and all of them are reached by the same one source: the
    /// alphabet must not decide which twenty are fingerprinted.
    #[test]
    fn a_column_built_straight_from_the_sources_outranks_the_aggregates_downstream_of_it() {
        let mut models = names(&["model.legacy.stg_orders"]);
        models.extend((0..25).map(|i| format!("model.legacy.agg_{i:02}")));
        let mut edges = vec![edge(LEGACY_ORDERS, "amount", "model.legacy.stg_orders", "amount", "rename")];
        edges
            .extend((0..25).map(|i| edge("model.legacy.stg_orders", "amount", &format!("model.legacy.agg_{i:02}"), "amount", "aggregate")));
        let t = project(&[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")], &models, &[], edges, Vec::new(), Vec::new());
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Json);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["candidates_considered"], 26);
        let first = &v["matches"][0];
        assert_eq!((first["name"].as_str(), &first["hops"]), (Some("stg_orders.amount"), &json!(1)));
        assert_eq!(v["matches"][1]["hops"], 2);
        let (text, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(text.contains("  matches\n    stg_orders.amount   shares 1 of 1"), "{text}");
    }

    /// Two columns the same number of edges from the source and the same share
    /// of it: the one that copies, as this one does, comes before the one that
    /// computes, though its name is later.
    #[test]
    fn a_tie_goes_to_the_column_whose_class_agrees_before_its_name() {
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D")],
            &names(&["model.legacy.a_calc", "model.legacy.z_copy"]),
            &[],
            vec![
                edge(LEGACY_ORDERS, "amount", "model.legacy.a_calc", "amount", "transform"),
                edge(LEGACY_ORDERS, "amount", "model.legacy.z_copy", "amount", "rename"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let h = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge(ORDERS, "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        let order: Vec<&str> = out.lines().filter(|l| l.contains("shares")).map(|l| l.trim().split("   ").next().unwrap()).collect();
        assert_eq!(order, ["z_copy.amount", "a_calc.amount"], "{out}");
    }

    /// An edge collin inferred is a copy, and the line says the set rests on a
    /// guess, beside the mark for a name collin lost.
    #[test]
    fn an_inferred_edge_is_a_copy_and_marks_the_fingerprint() {
        let g = project(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.stg", "model.shop.orders"]),
            &[],
            vec![
                edge(ORDERS, "amount", "model.shop.stg", "amount", "inferred"),
                edge("model.shop.stg", "amount", "model.shop.orders", "amount", "rename"),
            ],
            Vec::new(),
            vec![gap("model.shop.stg", "amount", "name_unresolved", "tax")],
        );
        let fp = fingerprint(&g, at(&g, "model.shop.orders", "amount"));
        assert_eq!(fp.value.get(&source("raw", "orders", "amount")), Some(&Class::Copy));
        assert!(fp.inferred && fp.partial);
        let (out, _, _) = run(&g, &there(), &ask("orders.amount"), Output::Name);
        assert!(out.contains("  sources, value   RAW.ORDERS.AMOUNT copy (partial) (inferred)\n"), "{out}");
        // Without one, no mark; the JSON copy says so either way.
        let (out, _, _) = run(&here(), &there(), &ask("orders.amount"), Output::Name);
        assert!(!out.contains("(inferred)"), "{out}");
        let v: serde_json::Value = serde_json::from_str(&run(&g, &there(), &ask("orders.amount"), Output::Json).0).unwrap();
        assert_eq!(v["fingerprint"]["inferred"], true);
    }

    /// A column the SQL sets, and one read from a table no node owns, are
    /// recorded as not shared, and the walk goes on through their other edges.
    #[test]
    fn a_generated_column_and_an_outside_one_are_not_shared_yet_their_other_edges_are_walked() {
        let g = project_with(
            &[Src(ORDERS, "raw", "orders", "RAW", "D")],
            &names(&["model.shop.stg", "model.shop.orders"]),
            &[],
            vec![
                edge(ORDERS, "amount", "model.shop.stg", "amount", "rename"),
                edge("rel:RAW.PUBLIC.TAXES", "rate", "model.shop.stg", "amount", "transform"),
                edge("model.shop.stg", "amount", "model.shop.orders", "amount", "rename"),
                edge(ORDERS, "tax", "model.shop.orders", "channel", "rename"),
            ],
            Vec::new(),
            Vec::new(),
            vec![crate::collin::RawRoot { node: "model.shop.orders".into(), column: "channel".into(), expressions: vec!["'web'".into()] }],
        );
        let outside = fingerprint(&g, at(&g, "model.shop.orders", "amount"));
        assert_eq!(outside.value.keys().map(SourceCol::said).collect::<Vec<_>>(), ["RAW.ORDERS.AMOUNT"]);
        assert_eq!(outside.not_shared, [at(&g, "model.shop.stg", "amount")].into_iter().collect());
        let generated = fingerprint(&g, at(&g, "model.shop.orders", "channel"));
        assert_eq!(generated.value.keys().map(SourceCol::said).collect::<Vec<_>>(), ["RAW.ORDERS.TAX"]);
        assert_eq!(generated.not_shared, [at(&g, "model.shop.orders", "channel")].into_iter().collect());
    }

    /// One side of a pair: `orders.amount` renamed from RAW.ORDERS.AMOUNT and
    /// computed from the `value` columns beside it, with rules reading the
    /// columns each lists.
    fn sided(pkg: &str, src: &'static str, model: &str, value: &[&str], rules: &[(&str, &str, &[&str])]) -> Graph {
        let id = format!("model.{pkg}.{model}");
        let mut edges = vec![edge(src, "amount", &id, "amount", "rename")];
        edges.extend(value.iter().map(|c| edge(src, c, &id, "amount", "transform")));
        let rules = rules
            .iter()
            .map(|(clause, text, cols)| rule(&id, clause, text, false, &cols.iter().map(|c| (src, *c)).collect::<Vec<_>>()))
            .collect();
        project(&[Src(src, "raw", "orders", "RAW", "D")], &[id], &[], edges, rules, Vec::new())
    }

    fn json_of(here: &Graph, there: &Graph, a: &Ask) -> serde_json::Value {
        serde_json::from_str(&run(here, there, a, Output::Json).0).unwrap()
    }

    fn suffixed(list: &[&str]) -> Ask {
        Ask { table_suffix: list.iter().map(|s| s.to_string()).collect(), ..ask("orders.amount") }
    }

    /// This project reads the change table of Qlik Replicate, the other the
    /// base table: nothing is shared until the suffix is named.
    fn cdc_pair() -> (Graph, Graph) {
        let h = project(
            &[Src("source.shop.raw.orders_ct", "raw", "ORDERS__CT", "RAW", "DEV_DB")],
            &names(&["model.shop.orders"]),
            &[],
            vec![edge("source.shop.raw.orders_ct", "amount", "model.shop.orders", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        (h, sided("legacy", LEGACY_ORDERS, "fct_orders", &[], &[]))
    }

    #[test]
    fn a_change_table_is_no_match_until_the_suffix_is_named_and_stderr_names_it() {
        let (h, t) = cdc_pair();
        let (out, err, code) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert_eq!(code, ANSWERED);
        assert_eq!(out, "");
        assert_eq!(
            err,
            "note: 1 table this column reads is in the other project as the same name without __CT: --table-suffix __ct reads them as one\n\
             no shared source table: this project has 1 source table, the other 1 source table, and no table is in both\n"
        );
        let (out, err, _) = run(&h, &t, &suffixed(&["__ct"]), Output::Name);
        assert!(!err.contains("--table-suffix"), "no hint once the suffix is named: {err}");
        assert!(out.contains("  sources, value   RAW.ORDERS.AMOUNT copy\n"), "{out}");
        assert!(out.contains("  tables folded   here RAW.ORDERS__CT   there none\n"), "{out}");
        assert!(out.contains("    fct_orders.amount   shares 1 of 1   missing none   extra none\n"), "{out}");
        let v = json_of(&h, &t, &suffixed(&["__ct"]));
        assert_eq!(v["folded"], json!({ "here": ["RAW.ORDERS__CT"], "there": [] }));
        // A flag that cuts nothing says so.
        let (out, _, _) = run(&here(), &there(), &suffixed(&["__zz"]), Output::Name);
        assert!(out.contains("  databases   RAW.ORDERS, RAW.PAYMENTS   here DEV_DB   there PROD_DB\n  tables folded   here none   there none\n  matches\n"), "{out}");
        // Without the flag the card has no such line.
        let (out, _, _) = run(&here(), &there(), &ask("orders.amount"), Output::Name);
        assert!(!out.contains("tables folded"), "{out}");
    }

    #[test]
    fn the_hint_reads_a_tail_the_other_way_round_and_names_the_commonest() {
        // The other project is the one with the change table.
        let t = project(
            &[Src("source.legacy.raw.orders_ct", "raw", "ORDERS__CT", "raw", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge("source.legacy.raw.orders_ct", "amount", "model.legacy.m", "amount", "rename")],
            Vec::new(),
            Vec::new(),
        );
        let (_, err, _) = run(&sided("shop", ORDERS, "orders", &[], &[]), &t, &ask("orders.amount"), Output::Name);
        assert!(
            err.starts_with(
                "note: 1 table this column reads is in the other project as the same name with __CT: --table-suffix __ct reads"
            ),
            "{err}"
        );
        // Two tables read with `__ct` and one with `_del`: the commoner.
        let read = |ids: &[(&'static str, &'static str, &'static str)]| {
            let srcs: Vec<Src> = ids.iter().map(|&(id, schema, table)| Src(id, "raw", table, schema, "D")).collect();
            let edges = ids.iter().map(|(id, ..)| edge(id, "x", "model.shop.m", "x", "transform")).collect();
            project(&srcs, &names(&["model.shop.m"]), &[], edges, Vec::new(), Vec::new())
        };
        let h = read(&[("source.shop.raw.a", "RAW", "A"), ("source.shop.raw.b", "RAW", "B"), ("source.shop.raw.c", "RAW", "C")]);
        let t = read(&[
            ("source.legacy.raw.a", "RAW", "A__CT"),
            ("source.legacy.raw.b", "RAW", "B__CT"),
            ("source.legacy.raw.c", "RAW", "C_DEL"),
        ]);
        let (_, err, _) = run(&h, &t, &ask("m.x"), Output::Name);
        assert!(
            err.starts_with(
                "note: 2 tables this column reads are in the other project as the same name with __CT: --table-suffix __ct reads"
            ),
            "{err}"
        );
        // A table of another schema never aligns (A__CT is in OTHER), and a tail
        // without a word (B_) or one not led by `_` (the shared C) is none.
        let t =
            read(&[("source.legacy.raw.a", "OTHER", "A__CT"), ("source.legacy.raw.b", "RAW", "B_"), ("source.legacy.raw.c", "RAW", "C")]);
        let (_, err, _) = run(&h, &t, &ask("m.x"), Output::Name);
        assert!(!err.contains("--table-suffix"), "{err}");
    }

    #[test]
    fn a_table_is_cut_by_the_first_suffix_it_ends_with_and_one_named_as_the_suffix_is_not() {
        let g = project(
            &[
                Src("source.shop.raw.a", "raw", "orders__ct", "RAW", "D"),
                Src("source.shop.raw.b", "raw", "payments_del", "RAW", "D"),
                Src("source.shop.raw.c", "raw", "__ct", "RAW", "D"),
                Src("source.shop.raw.d", "raw", "orders", "RAW", "D"),
            ],
            &[],
            &[],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let places = Places::new(&g, &["__ct".to_string(), "_del".to_string()]);
        let mut keys: Vec<&(String, String)> = places.by_place.keys().collect();
        keys.sort();
        assert_eq!(
            keys.iter().map(|(s, t)| format!("{s}.{t}")).collect::<Vec<_>>(),
            ["raw.__ct", "raw.orders", "raw.payments"],
            "a table named as the suffix keeps its name"
        );
        // The table and its change table are one place, listed by node.
        assert_eq!(places.get(&("raw".to_string(), "orders".to_string())), [g.index["source.shop.raw.a"], g.index["source.shop.raw.d"]]);
        assert_eq!(places.folded.len(), 2);
    }

    /// The change table and the base table both declared in the other project,
    /// and the change table in this one: folded on both sides, one source.
    #[test]
    fn folding_happens_on_both_sides_and_two_declarations_of_one_table_count_once() {
        let t = project(
            &[Src(LEGACY_ORDERS, "raw", "orders", "raw", "D"), Src("source.legacy.cdc.orders_ct", "cdc", "ORDERS__CT", "raw", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![
                edge(LEGACY_ORDERS, "amount", "model.legacy.m", "amount", "rename"),
                edge("source.legacy.cdc.orders_ct", "amount", "model.legacy.m", "amount", "rename"),
            ],
            Vec::new(),
            Vec::new(),
        );
        let (h, _) = cdc_pair();
        let suffix = ["__ct".to_string()];
        let (places_h, places_t) = (Places::new(&h, &suffix), Places::new(&t, &suffix));
        let fp = super::fingerprint(&h, &places_h, at(&h, "model.shop.orders", "amount"));
        assert_eq!(fp.value.keys().map(SourceCol::said).collect::<Vec<_>>(), ["RAW.ORDERS.AMOUNT"]);
        let (found, _) = candidates(&fp, &t, &places_t);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].hits, found[0].hops), (1, 1));
        let v = json_of(&h, &t, &suffixed(&["__ct"]));
        assert_eq!(v["folded"], json!({ "here": ["RAW.ORDERS__CT"], "there": ["RAW.ORDERS__CT"] }));
        assert_eq!(v["matches"][0]["name"], "m.amount");
        // Rules read a folded table's column as the base table's.
        let h = sided("shop", ORDERS, "orders", &[], &[("WHERE", "deleted = 0", &["deleted"])]);
        let t = project(
            &[Src("source.legacy.cdc.orders_ct", "cdc", "ORDERS__CT", "raw", "D")],
            &names(&["model.legacy.m"]),
            &[],
            vec![edge("source.legacy.cdc.orders_ct", "amount", "model.legacy.m", "amount", "rename")],
            vec![rule("model.legacy.m", "WHERE", "deleted = 0", false, &[("source.legacy.cdc.orders_ct", "deleted")])],
            Vec::new(),
        );
        let v = json_of(&h, &t, &suffixed(&["__ct"]));
        assert_eq!(v["rules"]["both"][0]["sources"], json!([{ "schema": "raw", "table": "orders", "column": "deleted" }]), "{v}");
    }

    #[test]
    fn rules_list_filters_before_joins_and_what_reads_the_values_tables_first_and_the_cut_shows_them() {
        // A rule here keeps the rules of both sides compared; it pairs with none there.
        let h = sided("shop", ORDERS, "orders", &[], &[("JOIN", "z = 1", &["zz"])]);
        // JOINs on the value's table, one WHERE on it, one WHERE elsewhere
        // (another table), a wide WHERE on it and a JOIN elsewhere.
        let id = LEGACY_ORDERS;
        let mut rules = vec![
            rule("model.legacy.fct", "JOIN", "a.k = b.k", false, &[(id, "k")]),
            rule("model.legacy.fct", "WHERE", "r.region = 'x'", false, &[("source.legacy.raw.regions", "region")]),
            rule("model.legacy.fct", "WHERE", "deleted = 0", false, &[(id, "deleted")]),
            rule("model.legacy.fct", "WHERE", "a > 0 and b > 0", false, &[(id, "a"), (id, "b")]),
            rule("model.legacy.fct", "JOIN", "r.id = o.id", false, &[("source.legacy.raw.regions", "id")]),
            rule("model.legacy.fct", "LIMIT", "10", false, &[(id, "k")]),
        ];
        let t = project(
            &[Src(id, "raw", "orders", "RAW", "D"), Src("source.legacy.raw.regions", "raw", "regions", "RAW", "D")],
            &names(&["model.legacy.fct"]),
            &[],
            vec![edge(id, "amount", "model.legacy.fct", "amount", "rename")],
            rules.clone(),
            Vec::new(),
        );
        let v = json_of(&h, &t, &ask("orders.amount"));
        let listed: Vec<String> = v["rules"]["there_only"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| format!("{} {}", r["clause"].as_str().unwrap(), r["on_value_tables"]))
            .collect();
        assert_eq!(listed, ["WHERE true", "WHERE true", "WHERE false", "JOIN true", "JOIN false", "LIMIT true"]);
        let widths: Vec<usize> =
            v["rules"]["there_only"].as_array().unwrap().iter().take(2).map(|r| r["sources"].as_array().unwrap().len()).collect();
        assert_eq!(widths, [1, 2], "the narrower rule first");
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(out.contains("  rules, there only   6, 4 on the value's tables\n    WHERE on RAW.ORDERS.DELETED"), "{out}");

        // Thirteen joins on the table and one WHERE on another: the cut at
        // twelve shows the WHERE, which the clause alone would put last.
        rules = (0..13).map(|i| rule("model.legacy.fct", "JOIN", &format!("j{i:02} = 1"), false, &[(id, &format!("j{i:02}"))])).collect();
        rules.push(rule("model.legacy.fct", "WHERE", "r.region = 'x'", false, &[("source.legacy.raw.regions", "region")]));
        let t = project(
            &[Src(id, "raw", "orders", "RAW", "D"), Src("source.legacy.raw.regions", "raw", "regions", "RAW", "D")],
            &names(&["model.legacy.fct"]),
            &[],
            vec![edge(id, "amount", "model.legacy.fct", "amount", "rename")],
            rules,
            Vec::new(),
        );
        let (out, err, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(
            out.contains("  rules, there only   14, 13 on the value's tables\n    WHERE on RAW.REGIONS.REGION   `r.region = 'x'`\n"),
            "{out}"
        );
        assert!(out.contains("\n    +2\n") && err.contains("a group of rules is cut"), "{out}");
    }

    #[test]
    fn a_rule_and_the_one_that_reads_more_of_the_same_columns_are_a_near_pair() {
        let (a, b, c) = ("status", "region", "flag");
        // Here the WHERE reads one column more than there: a pair, in neither only group.
        let h = sided(
            "shop",
            ORDERS,
            "orders",
            &["status"],
            &[("WHERE", "status = 'Y' and region = 'N' and flag = 1", &[a, b, c]), ("JOIN", "x = y", &[a, b])],
        );
        let t = sided(
            "legacy",
            LEGACY_ORDERS,
            "fct_orders",
            &["region"],
            &[("WHERE", "region = 'N' and status = 'Y'", &[a, b]), ("WHERE", "k = 1", &[c])],
        );
        let v = json_of(&h, &t, &ask("orders.amount"));
        let near = &v["rules"]["near"];
        assert_eq!(near.as_array().unwrap().len(), 1, "{v}");
        assert_eq!(near[0]["clause"], "WHERE");
        let said =
            |x: &serde_json::Value| x.as_array().unwrap().iter().map(|s| s["column"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(
            (said(&near[0]["sources"]), said(&near[0]["here_also"]), said(&near[0]["there_also"])),
            (vec!["region".to_string(), "status".to_string()], vec!["flag".to_string()], Vec::new())
        );
        assert_eq!(near[0]["here"][0]["text"], "status = 'Y' and region = 'N' and flag = 1");
        assert_eq!(near[0]["there"][0]["text"], "region = 'N' and status = 'Y'");
        // Each rule is in one group: the JOIN stays here only, the lone-column WHERE there only.
        assert_eq!(v["rules"]["here_only"].as_array().unwrap().len(), 1);
        assert_eq!(v["rules"]["here_only"][0]["clause"], "JOIN");
        assert_eq!(v["rules"]["there_only"].as_array().unwrap().len(), 1);
        // The mark: the here rule's `region` is in there's value, the there rule's `status` in here's.
        assert_eq!(said(&near[0]["here_in_other_value"]), ["region"]);
        assert_eq!(said(&near[0]["there_in_other_value"]), ["status"]);
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(
            out.contains(
                "  rules, near   1, 1 on the value's tables\n    WHERE on RAW.ORDERS.REGION, RAW.ORDERS.STATUS   here also RAW.ORDERS.FLAG   \
                 here `status = 'Y' and region = 'N' and flag = 1`   there `region = 'N' and status = 'Y'`   \
                 here in the value RAW.ORDERS.STATUS   there in the value RAW.ORDERS.REGION\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_pair_needs_the_same_clause_a_set_inside_the_other_and_at_least_half_of_it() {
        let cols = ["c0", "c1", "c2", "c3"];
        // One column against four: below one half. Two against four: a pair.
        let h = sided("shop", ORDERS, "orders", &[], &[("WHERE", "wide", &cols), ("HAVING", "h", &cols[..2])]);
        let t = sided(
            "legacy",
            LEGACY_ORDERS,
            "fct_orders",
            &[],
            &[("WHERE", "one", &cols[..1]), ("WHERE", "two", &cols[..2]), ("JOIN", "join", &cols)],
        );
        let v = json_of(&h, &t, &ask("orders.amount"));
        let near = v["rules"]["near"].as_array().unwrap();
        assert_eq!(near.len(), 1, "{v}");
        assert_eq!((near[0]["here"][0]["text"].as_str(), near[0]["there"][0]["text"].as_str()), (Some("wide"), Some("two")));
        // The one-column WHERE and the JOIN pair with nothing; the HAVING has no HAVING there.
        let only =
            |g: &str| v["rules"][g].as_array().unwrap().iter().map(|r| r["clause"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(only("here_only"), ["HAVING"]);
        assert_eq!(only("there_only"), ["WHERE", "JOIN"]);
        // Two rules here that nest in one there: the one with fewer extra columns is paired, once.
        let h = sided("shop", ORDERS, "orders", &[], &[("WHERE", "wide", &cols), ("WHERE", "mid", &cols[..3])]);
        let t = sided("legacy", LEGACY_ORDERS, "fct_orders", &[], &[("WHERE", "two", &cols[..2])]);
        let v = json_of(&h, &t, &ask("orders.amount"));
        assert_eq!(v["rules"]["near"].as_array().unwrap().len(), 1);
        assert_eq!(v["rules"]["near"][0]["here"][0]["text"], "mid");
        assert_eq!(v["rules"]["here_only"][0]["here"][0]["text"], "wide");
    }

    #[test]
    fn a_filter_the_other_side_computes_with_says_so_and_a_join_never_does() {
        let h = sided("shop", ORDERS, "orders", &["flag"], &[("JOIN", "o.flag = f.flag", &["flag"]), ("WHERE", "tax > 0", &["tax"])]);
        let t = sided(
            "legacy",
            LEGACY_ORDERS,
            "fct_orders",
            &["tax"],
            &[("WHERE", "flag = 'Y'", &["flag"]), ("JOIN", "a.tax = b.tax", &["tax"])],
        );
        let v = json_of(&h, &t, &ask("orders.amount"));
        let marked = |g: &str| -> Vec<(String, usize)> {
            v["rules"][g]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r["clause"].as_str().unwrap().to_string(), r.get("in_other_value").map_or(0, |m| m.as_array().unwrap().len())))
                .collect()
        };
        assert_eq!(marked("there_only"), [("WHERE".to_string(), 1), ("JOIN".to_string(), 0)]);
        assert_eq!(marked("here_only"), [("WHERE".to_string(), 1), ("JOIN".to_string(), 0)]);
        assert!(v["rules"]["near"].as_array().unwrap().is_empty());
        let (out, _, _) = run(&h, &t, &ask("orders.amount"), Output::Name);
        assert!(out.contains("    WHERE on RAW.ORDERS.FLAG   `flag = 'Y'`   here in the value RAW.ORDERS.FLAG\n"), "{out}");
        assert!(out.contains("    WHERE on RAW.ORDERS.TAX   `tax > 0`   there in the value RAW.ORDERS.TAX\n"), "{out}");
        assert!(out.contains("    JOIN on RAW.ORDERS.FLAG   `o.flag = f.flag`\n"), "{out}");
    }

    #[test]
    fn the_same_inputs_print_the_same_card_with_the_new_groups() {
        let (c0, c1, c2, c3) = ("c0", "c1", "c2", "c3");
        let (near_h, near_t) = (
            sided("shop", ORDERS, "orders", &["c0"], &[("WHERE", "a", &[c0, c1, c2]), ("WHERE", "b", &[c0, c1, c3]), ("JOIN", "j", &[c0])]),
            sided(
                "legacy",
                LEGACY_ORDERS,
                "fct_orders",
                &["c1"],
                &[("WHERE", "x", &[c0, c1]), ("WHERE", "y", &[c1, c2]), ("JOIN", "k", &[c1])],
            ),
        );
        let (cdc_h, cdc_t) = cdc_pair();
        let cases: [(&Graph, &Graph, Ask); 4] = [
            (&here(), &there(), ask("orders.amount")),
            (&near_h, &near_t, ask("orders.amount")),
            (&cdc_h, &cdc_t, ask("orders.amount")),
            (&cdc_h, &cdc_t, suffixed(&["__ct"])),
        ];
        for (h, t, a) in cases {
            for output in [Output::Json, Output::Name] {
                let first = run(h, t, &a, output);
                for _ in 0..5 {
                    assert_eq!(run(h, t, &a, output), first);
                }
            }
        }
        // The near fixture does pair, and the cdc one does hint.
        assert_eq!(json_of(&near_h, &near_t, &ask("orders.amount"))["rules"]["near"].as_array().unwrap().len(), 1);
        assert!(run(&cdc_h, &cdc_t, &ask("orders.amount"), Output::Name).1.contains("--table-suffix __ct"));
    }

    type Rules = BTreeMap<BTreeSet<usize>, String>;

    fn sorted<'a>(own: &'a Rules, other: &Rules) -> Vec<(&'a BTreeSet<usize>, &'a String)> {
        let mut v: Vec<_> = own.iter().filter(|(k, _)| !other.contains_key(*k)).collect();
        v.sort_by_key(|(k, _)| k.len());
        v
    }

    /// Rules of one clause on columns c00..c09, by a fixed generator: the pairs
    /// the index finds are the pairs of comparing every set with every other.
    #[test]
    fn the_near_pairs_are_those_of_comparing_every_here_rule_with_every_there_rule() {
        let mut seed = 7u64;
        let mut next = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut side = |tag: &str| -> BTreeMap<BTreeSet<usize>, String> {
            let mut rules = BTreeMap::new();
            while rules.len() < 40 {
                let set: BTreeSet<usize> = (0..1 + next(6)).map(|_| next(10) as usize).collect();
                let text = format!("{tag}{}", rules.len());
                rules.entry(set).or_insert(text);
            }
            rules
        };
        let (hs, ts) = (side("h"), side("t"));
        let column = |c: &usize| format!("c{c:02}");
        let build = |pkg: &str, src: &'static str, model: &str, rules: &BTreeMap<BTreeSet<usize>, String>| {
            let cols: Vec<(String, Vec<String>)> =
                rules.iter().map(|(set, text)| (text.clone(), set.iter().map(column).collect())).collect();
            let list: Vec<(&str, &str, Vec<&str>)> =
                cols.iter().map(|(t, c)| ("WHERE", t.as_str(), c.iter().map(String::as_str).collect())).collect();
            let list: Vec<(&str, &str, &[&str])> = list.iter().map(|(a, b, c)| (*a, *b, c.as_slice())).collect();
            sided(pkg, src, model, &[], &list)
        };
        let (h, t) = (build("shop", ORDERS, "orders", &hs), build("legacy", LEGACY_ORDERS, "fct_orders", &ts));
        // The reference: both-sides rules leave, the rest sort by width then
        // columns as the groups do, pairs sort by extra columns then position.
        let (hv, tv) = (sorted(&hs, &ts), sorted(&ts, &hs));
        let mut pairs = Vec::new();
        for (i, (hk, _)) in hv.iter().enumerate() {
            for (j, (tk, _)) in tv.iter().enumerate() {
                let (small, large) = (hk.len().min(tk.len()), hk.len().max(tk.len()));
                if hk.is_subset(tk) | tk.is_subset(hk) && small * 2 >= large {
                    pairs.push((large - small, i, j));
                }
            }
        }
        pairs.sort_unstable();
        let (mut used_h, mut used_t) = (HashSet::new(), HashSet::new());
        let mut want: Vec<(String, String)> = Vec::new();
        for (_, i, j) in pairs {
            if used_h.contains(&i) || used_t.contains(&j) {
                continue;
            }
            used_h.insert(i);
            used_t.insert(j);
            want.push((hv[i].1.clone(), tv[j].1.clone()));
        }
        assert!(want.len() > 3, "the generator makes pairs: {want:?}");
        let v = json_of(&h, &t, &ask("orders.amount"));
        let mut got: Vec<(String, String)> = v["rules"]["near"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (n["here"][0]["text"].as_str().unwrap().to_string(), n["there"][0]["text"].as_str().unwrap().to_string()))
            .collect();
        // The group is listed by the extra columns, the reference by the greedy order: same pairs.
        got.sort();
        want.sort();
        assert_eq!(got, want);
        // Paired rules left their groups, the rest stayed.
        let only = |g: &str| v["rules"][g].as_array().unwrap().len();
        assert_eq!((only("here_only"), only("there_only")), (hv.len() - want.len(), tv.len() - want.len()));
    }

    /// A table declared with and without the suffix, the walk reading only the
    /// base one: the cut table is not listed.
    #[test]
    fn a_cut_table_the_walk_did_not_reach_is_not_listed() {
        let both = |read: &str| {
            project(
                &[
                    Src("source.shop.raw.orders", "raw", "ORDERS", "RAW", "D"),
                    Src("source.shop.raw.orders_ct", "raw", "ORDERS__CT", "RAW", "D"),
                ],
                &names(&["model.shop.orders"]),
                &[],
                vec![edge(read, "amount", "model.shop.orders", "amount", "rename")],
                Vec::new(),
                Vec::new(),
            )
        };
        let t = sided("legacy", LEGACY_ORDERS, "fct_orders", &[], &[]);
        let v = json_of(&both("source.shop.raw.orders"), &t, &suffixed(&["__ct"]));
        assert_eq!(v["folded"], json!({ "here": [], "there": [] }));
        let v = json_of(&both("source.shop.raw.orders_ct"), &t, &suffixed(&["__ct"]));
        assert_eq!(v["folded"], json!({ "here": ["RAW.ORDERS__CT"], "there": [] }));
    }

    /// A layered project of invented models, each built from three of the layer
    /// below by value, filter and join-key edges, with rules on every model.
    fn layered(pkg: &str, layers: usize, width: usize, cols: usize) -> Graph {
        let src_ids: Vec<String> = (0..width).map(|t| format!("source.{pkg}.raw.t{t}")).collect();
        let srcs: Vec<Src> = src_ids
            .iter()
            .enumerate()
            .map(|(t, id)| Src(Box::leak(id.clone().into_boxed_str()), "raw", Box::leak(format!("t{t}").into_boxed_str()), "RAW", "D"))
            .collect();
        let mut models = Vec::new();
        let mut edges = Vec::new();
        let mut rules = Vec::new();
        let mut prev: Vec<String> = src_ids.clone();
        for l in 0..layers {
            let mut cur = Vec::new();
            for i in 0..width {
                let m = format!("model.{pkg}.l{l}_m{i}");
                let p1 = prev[i % prev.len()].clone();
                let p2 = prev[(i * 7 + 3 + l) % prev.len()].clone();
                let p3 = prev[(i * 13 + 5 + 2 * l) % prev.len()].clone();
                for k in 0..cols {
                    let c = format!("c{k}");
                    edges.push(edge(&p1, &c, &m, &c, "rename"));
                    edges.push(edge(&p2, &c, &m, &c, "transform"));
                    edges.push(edge(&p1, "c0", &m, &c, "join_key"));
                    edges.push(edge(&p2, "c0", &m, &c, "join_key"));
                    edges.push(edge(&p1, "c1", &m, &c, "filter"));
                    edges.push(edge(&p3, &c, &m, &c, "transform"));
                    edges.push(edge(&p3, "c0", &m, &c, "join_key"));
                }
                rules.push(rule(&m, "JOIN", "a.c0 = b.c0", false, &[(p1.as_str(), "c0"), (p2.as_str(), "c0")]));
                rules.push(rule(&m, "WHERE", "a.c1 > 0", false, &[(p1.as_str(), "c1")]));
                rules.push(rule(&m, "WHERE", "b.c2 > 0", false, &[(p2.as_str(), "c2"), (p1.as_str(), "c3")]));
                rules.push(rule(&m, "JOIN", "c.c0 = a.c0", false, &[(p3.as_str(), "c0"), (p3.as_str(), &format!("c{}", 4 + i % 30))]));
                cur.push(m.clone());
                models.push(m);
            }
            prev = cur;
        }
        project(&srcs, &models, &[], edges, rules, Vec::new())
    }

    /// Run by hand: `L=15 W=200 C=40 cargo test --release -- --ignored --nocapture bench_layered`.
    #[test]
    #[ignore]
    fn bench_layered() {
        let layers: usize = std::env::var("L").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
        let width: usize = std::env::var("W").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
        let cols: usize = std::env::var("C").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
        let t0 = std::time::Instant::now();
        let h = layered("shop", layers, width, cols);
        let t = layered("legacy", layers, width, cols);
        eprintln!("built in {:?}", t0.elapsed());
        let t1 = std::time::Instant::now();
        let fp = fingerprint(&h, at(&h, &format!("model.shop.l{}_m0", layers - 1), "c5"));
        eprintln!("one fingerprint {:?}: value {} rows {} models {}", t1.elapsed(), fp.value.len(), fp.rows.len(), fp.models.len());
        for top in [format!("l{}_m0.c5", layers - 1), format!("l{}_m17.c9", layers / 2)] {
            let t2 = std::time::Instant::now();
            let (out, _, code) = run(&h, &t, &ask(&top), Output::Name);
            let best = out.lines().skip_while(|l| *l != "  matches").nth(1).unwrap_or("none").trim().to_string();
            eprintln!("respond {top} {:?} code {code} lines {} bytes {} best {best}", t2.elapsed(), out.lines().count(), out.len());
        }
        let at_rest = places(&h);
        let mut values = ValueSources::new(&h, &at_rest);
        let t3 = std::time::Instant::now();
        let _ = side_rules(&mut values, &fp.models);
        eprintln!("side_rules here {:?} walks {}", t3.elapsed(), values.walks);
    }
}
