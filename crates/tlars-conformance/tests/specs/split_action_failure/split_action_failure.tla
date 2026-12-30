---- MODULE split_action_failure ----
\* TLC cannot split a next-state relation at a named theorem: a cast fails. The operator whose
\* body it was splitting then becomes one action, and the actions already split from that body
\* stay, so Up is an action both by itself and as a part of Move.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Up == x < 3 /\ x' = x + 1
THEOREM Wrap == x = 3 /\ x' = 0
Move == Up \/ Wrap
Stay == x' = x
Next == Move \/ Stay
====
