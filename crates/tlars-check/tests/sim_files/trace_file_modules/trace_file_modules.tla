---- MODULE trace_file_modules ----
\* Each behaviour becomes a module `trace_0_<n>`: finite stuttering is left out, each state
\* is printed as `/\ v = e` under the location of the action that reached it, with the
\* action's bound parameters.
EXTENDS Naturals, Sequences
VARIABLES x, s
Init == x = 0 /\ s = <<>>
Step(d) == x' = (x + d) % 3 /\ s' = Append(s, [d |-> d])
Stay == UNCHANGED <<x, s>>
Next == (\E d \in 1..2 : Step(d)) \/ Stay
====
