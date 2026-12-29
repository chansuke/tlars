---- MODULE coverage_error_liveness ----
\* As coverage_error_action_property, for an error in a liveness property, whose step TLC
\* evaluates again in the worker.
EXTENDS Naturals
VARIABLE x
F == [i \in 0..1 |-> i]
Init == x = 0
Up == x < 3 /\ x' = x + 1
Next == Up
Spec == Init /\ [][Next]_x /\ WF_x(Next)
Live == <>(LET g == [i \in Nat |-> F[i] + i] IN g[x] > 9)
====
