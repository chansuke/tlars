---- MODULE coverage_instance_action ----
\* Coverage of actions reached through an INSTANCE with substitutions: each substitution
\* is evaluated, and counted, where the instantiated module reads the substituted symbol.
EXTENDS Naturals
VARIABLES x, y
M == INSTANCE coverage_instance_action_Counter WITH n <- x, limit <- y + 1
Init == /\ M!Start
        /\ y = 2
Next == \/ M!Step /\ UNCHANGED y
        \/ /\ M!Done
           /\ y' = y + 1
           /\ y < 4
           /\ x' = 0
Inv == M!Within
====
