---- MODULE coverage_possible_simulate ----
EXTENDS Naturals
VARIABLE x
\* As coverage_possible, with the simulator, whose workers hold the counts of `_Possible`.
Init == x = 0
Next == x < 4 /\ x' = x + 1
P == x = 3
====
