---- MODULE dump_dot_alias ----
\* The ALIAS labels every node of the graph, the ones a CONSTRAINT leaves out included, and
\* its random draws re-seed the stream as the state being expanded changes. TLCExt!Trace
\* fails for a state no worker has written, and the label then shows the error.
EXTENDS Naturals, Sequences, TLC, TLCExt
VARIABLES x, s
Init == x \in {0, 1} /\ s = "q\"uote"
Up == x < 3 /\ x' = x + 1 /\ s' = s
Back == x = 3 /\ x' = 0 /\ s' = "back\\slash"
Next == Up \/ Back
Small == x < 3
Shown == [x |-> x, twice |-> 2 * x, s |-> s, draw |-> RandomElement(1..100), trace |-> Trace]
====
