---- MODULE coverage_let_instance_theorem ----
\* The context of a LET that instantiates a module holds the module's named theorems and
\* assumptions too, and the cost model creator visits their bodies along with the
\* definitions. Those that nothing evaluates, such as Step, are not reported.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Move == LET M == INSTANCE coverage_let_instance_theorem_Lib WITH size <- 2 + 1, slot <- x
        IN M!Assign
Reset == LET M == INSTANCE coverage_let_instance_theorem_Lib WITH size <- 2 + 1, slot <- x
         IN x > 1 /\ x' = M!Double(x) - 2 * x
Next == Move \/ Reset
Inv == LET M(k) == INSTANCE coverage_let_instance_theorem_Lib WITH size <- 2 + k, slot <- x
       IN M(1)!Limit > x
Low == LET M == INSTANCE coverage_let_instance_theorem_Lib WITH size <- 2 * 1, slot <- x
       IN M!Even /\ M!Double(x) < 9
====
