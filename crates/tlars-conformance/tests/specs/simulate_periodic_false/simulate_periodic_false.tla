---- MODULE simulate_periodic_false ----
\* The progress thread evaluates `_PERIODIC` after its last report and reports the failed
\* assumption when it is FALSE; the run has already ended, so nothing else changes.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
Never == 1 > 2
====
