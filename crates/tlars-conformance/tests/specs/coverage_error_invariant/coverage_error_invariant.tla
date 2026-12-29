---- MODULE coverage_error_invariant ----
\* As coverage_error_action_property, for an error in an invariant: the failing state is
\* already known when TLC evaluates the step again.
EXTENDS Naturals
VARIABLE x
sq[i \in 0..3] == IF i = 3 THEN i \div (i - 3) ELSE i * i
Init == x = 0
Up == x < 5 /\ x' = x + 1
Stay == x' = x
Next == Up \/ Stay
Inv == LET f == [i \in Nat |-> sq[i] + i] IN f[x] >= x
====
