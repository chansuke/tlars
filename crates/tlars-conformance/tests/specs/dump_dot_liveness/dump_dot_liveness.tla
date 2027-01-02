---- MODULE dump_dot_liveness ----
\* The behaviour graph of a property with a tableau: the labels of the action checks, and the
\* dotted edges of the nodes that appear after their state was expanded.
EXTENDS Naturals
VARIABLES x, s
Init == x \in {0, 1} /\ s = "q\"uote"
A == x < 3 /\ x' = x + 1 /\ s' = s
B == x = 3 /\ x' = 0 /\ s' = "back\\slash"
Next == A \/ B
Spec == Init /\ [][Next]_<<x, s>> /\ WF_x(A) /\ SF_x(B)
Live == [](x = 0 => <>(x = 3)) /\ [](x = 1 => []<>(x = 2))
====
