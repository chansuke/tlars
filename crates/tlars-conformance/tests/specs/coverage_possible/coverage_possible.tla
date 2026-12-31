---- MODULE coverage_possible ----
EXTENDS Naturals
VARIABLE x
\* TLC wraps each _POSSIBLE predicate in a definition of a module it generates. A state
\* predicate becomes a constraint, an action predicate an action constraint, and -coverage
\* reports both, down into `_Possible` and the predicate itself.
Init == x = 0
Next == x < 4 /\ x' = x + 1
Con == x < 9
Two == x = 2 \/ x = 3
Step == x' = 3 /\ x = 2
====
