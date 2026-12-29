---- MODULE coverage_error_next ----
\* As coverage_error_action_property, for an error in the second action: the successors of
\* the first one count twice, those of the failing one are never returned.
EXTENDS Naturals
VARIABLE x
f[i \in Nat] == IF i = 0 THEN 1 ELSE i * f[i - 1]
Init == x = 0
Up == x < 4 /\ x' = x + 1
Fail == LET g == [i \in Nat |-> f[i] + i]
        IN \E d \in 0..1 : x' = g[x] \div (3 - x + d) /\ x' = x
Next == Up \/ Fail
====
