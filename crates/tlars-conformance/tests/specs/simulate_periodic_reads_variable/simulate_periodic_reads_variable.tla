---- MODULE simulate_periodic_reads_variable ----
\* `_PERIODIC` is evaluated without a state, so reading a variable throws, which kills the
\* progress thread after its last report.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
Small == x < 3
====
