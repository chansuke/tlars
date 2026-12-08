---- MODULE simulate_rl_post_trace_null ----
\* `file=` makes `getTrace` drop the stuttering steps `B` takes and relink the states it
\* keeps, numbering them from one. A behaviour that ends in a dropped state keeps its old
\* level, so `sched=rl`'s `postTrace` walks past the first state and fails on
\* `getHash(null)`.
EXTENDS Naturals
VARIABLE x
Init == x = 0
A == x' = (x + 1) % 3
B == x' = x
Next == A \/ B
====
