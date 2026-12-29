---- MODULE instance_property_error_Inner ----
EXTENDS Naturals
VARIABLES n
F == [i \in 0..1 |-> i]
Init == n = 0
Step == n' = n + 1 /\ F[n] >= 0
Spec == Init /\ [][Step]_n
====
