---- MODULE coverage_error_init ----
\* As coverage_error_action_property, for an error in the initial predicate.
EXTENDS Naturals
VARIABLE x
f[i \in Nat] == IF i = 0 THEN 1 ELSE i * f[i - 1]
Init == LET g == [i \in Nat |-> f[i] + i]
        IN \E d \in 0..2 : x = g[d] \div (2 - d)
Next == x' = x
====
