---- MODULE possible_not_boolean ----
EXTENDS Naturals
VARIABLE x
\* The error is that of the IF in `_Possible!_Track`.
Init == x = 0
Next == x' = x
P == x + 1
====
