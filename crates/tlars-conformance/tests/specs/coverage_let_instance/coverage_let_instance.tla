---- MODULE coverage_let_instance ----
\* Coverage of a LET that instantiates a module: the LET's context holds the instance's
\* definitions, and TLC's coverage walks them in the context's order.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == LET I == INSTANCE coverage_let_instance_Step WITH n <- x
            Bound == 3
        IN /\ x < Bound
           /\ x' = I!Succ
Inv == LET J == INSTANCE coverage_let_instance_Step WITH n <- x IN J!Small
====
