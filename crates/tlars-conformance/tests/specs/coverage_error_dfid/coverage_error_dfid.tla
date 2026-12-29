---- MODULE coverage_error_dfid ----
\* As coverage_error_action_property, under depth-first iterative deepening.
EXTENDS Naturals
VARIABLE x
F == [i \in 0..1 |-> i]
Init == x = 0
Up == x < 3 /\ x' = x + 1
Stay == x' = x
Next == Up \/ Stay
Prop == [][LET g == [i \in Nat |-> F[i] + i] IN g[x] >= 0]_x
====
