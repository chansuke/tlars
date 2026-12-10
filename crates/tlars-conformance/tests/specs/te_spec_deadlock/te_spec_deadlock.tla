---- MODULE te_spec_deadlock ----
EXTENDS Naturals
VARIABLE x
Init == x \in {0, 1}
Next == x < 2 /\ x' = x + 1
====
