---- MODULE coverage_constraint_replaced ----
EXTENDS Naturals, TLC
VARIABLE x
\* Under -coverage a constraint is an action with the name of its definition, here Other and
\* not the Con of the cfg, and TLCGet("spec") gives the location of its body.
Init == x = 0
Next == x < 2 /\ x' = x + 1
Con == x < 9
Other == x < 8
ACon == x' < 9
Post == PrintT(<<TLCGet("spec").constraints, TLCGet("spec").actionconstraints>>)
====
