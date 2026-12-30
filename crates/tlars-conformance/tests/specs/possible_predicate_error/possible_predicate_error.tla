---- MODULE possible_predicate_error ----
EXTENDS Naturals
VARIABLE x
\* The error stack goes through the generated module and `_Possible` to the predicate.
Init == x = 0
Next == x < 4 /\ x' = x + 1
P == x < 2 \/ x = "a"
====
