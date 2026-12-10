---- MODULE inv_temporal_level ----
\* A temporal -inv expression fails the level check of the generated operator.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
====
