---- MODULE split_action_not_boolean ----
\* As split_action_failure, for a disjunct that is not a boolean expression: the failure to
\* split it is dropped, and the run stops when the action is evaluated.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Up == x < 3 /\ x' = x + 1
Bad == Up \/ 5
Next == Up \/ Bad
====
