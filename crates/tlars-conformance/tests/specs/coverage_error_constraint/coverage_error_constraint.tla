---- MODULE coverage_error_constraint ----
\* As coverage_error_action_property, for an error in a constraint, which stops the step
\* before the new state is known.
EXTENDS Naturals
VARIABLE x
F == [i \in 0..2 |-> i]
Init == x = 0
Up == x' = x + 1
Next == Up
Con == LET g == [i \in Nat |-> F[i] + 1] IN g[x] > 0
====
