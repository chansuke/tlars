---- MODULE coverage_trace_replay ----
\* The counterexample is rebuilt twice, once to print it and once for doPostCondition, and
\* both regenerate the initial state and every step, counting into the models.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 5
Inv == x # 3
====
