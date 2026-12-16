# 0189. An --against card folds change tables on request and ranks the rules that decide the value

Date: 2026-12-16 · Status: accepted · Extends 0146

**Trigger:** read before changing what makes two source tables the same under
`--against`, the order the rules of the card come in, or what pairs two rules
that are not the same.

## Context

A legacy star schema and the data vault project rebuilding it do not always read
the same tables. One may read the change tables a replication tool writes
(`RAW.ORDERS__CT`, Qlik Replicate's default suffix) where the other reads the
base table (`RAW.ORDERS`). 0146 keys a source by `(schema, table)`, so such a
pair shares no table, the figure is never found, and the card says so. Once it
did find the figure, two more things stopped the card from being read:

- The rule groups came in `BTreeMap` order, so every JOIN came before every
  WHERE, and the cut at twelve lines showed joins to dimensions while the row
  filters on the tables the figure is computed from sat past it.
- A rule one side writes as a WHERE and the other as a condition inside the value
  (a flag in an `iff` inside a `sum`), plus a WHERE that reads one column more,
  met on no `(clause, source set)`, so each landed in an "only" group with
  nothing tying the two.

## Decision

- **`--table-suffix SUFFIX[,SUFFIX...]` folds a table name, on both sides.** A
  source table whose name ends in a suffix is read as the table without it, the
  first suffix it ends with, never down to an empty name. It is built once a side
  as `Places`, which `against.rs` reads in place of `Node::place`; the place of a
  node elsewhere is untouched. The card gains a `tables folded` line (and
  `folded` in JSON) naming, as the manifest has them, the tables cut among those
  this column and the match read. The flag goes with `--against` and is refused
  over MCP as it is.
- **Folding is never automatic.** Without the flag, when a table this column
  reads is missing from the other project that has the same name with a tail
  starting with `_`, or the name without one, stderr says how many tables it
  would align and names the flag with the commonest tail (the first alphabetically
  on a tie). The search is the tables read times the other project's tables of
  one schema.
- **The rules of a group come in the order that decides the value first**:
  row filters (WHERE, HAVING, QUALIFY) before JOIN before any other clause;
  within them the rules that read a table one of the value sources of this column
  or of the match comes from (`on_value_tables` in JSON); then the fewer source
  columns; then the clause and the columns, as before, so the same pair prints
  the same on every start (0055). A group's heading counts its rules and how many
  are on those tables.
- **A `near` group pairs a rule here and a rule there** of the same clause when
  one source set contains the other and the smaller is at least half the larger.
  Pairs come from an index of source column to the rules there, taken greedily,
  the fewest extra columns first, each rule once. A paired rule leaves the "only"
  groups, so each rule is in one group. A pair prints the columns both read and
  the ones one side reads more (`here also`, `there also`).
- **A filter on one side only, or in a pair, names its columns the other side
  reads as value sources** (`in_other_value`; `here_in_other_value` and
  `there_in_other_value` on a pair), printed `here in the value ...` or `there in
  the value ...`. A JOIN never carries it. That is how a flag one side filters on
  and the other computes with shows on the line, from what the fingerprints
  already hold.

## Rejected

- **Folding without being asked**: a guessed fold could merge two real tables,
  and an answer must not shift on a guess (0055). The hint costs the agent one
  more call.
- **Pairing rules by their text**: 0146 rejected comparing texts, and an alias
  or a spelling would break it.
- **Reading a condition inside an aggregate in collin**: the mark gives the same
  reading from the fingerprints, and collin would need a model of `iff` inside a
  `sum` for it.
- **Ordering by clause name alone**: it put every JOIN before every WHERE, which
  is what hid the filters.

## Consequences

- A rule on a table the value does not come from is listed after the ones that
  are, within its clause class: a filter elsewhere before a join on the value's
  table.
- A pair is a reading aid, not a proof the two rules mean the same: both texts
  are printed.
