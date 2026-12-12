---- MODULE coverage_dfid ----
\* Coverage of a run that is not a breadth-first search: -dfid.
EXTENDS Naturals
VARIABLE x
Init == x \in {0, 1}
Next == \/ x < 3 /\ x' = x + 1
        \/ x > 0 /\ x' = x - 1
Inv == x < 10
Constr == x # 2 \/ x' = 0
====
