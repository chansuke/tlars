---- MODULE dump_dot_liveness_alias ----
\* Without a tableau the behaviour graph is written like the state graph, ALIAS included.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 4
Alias == [double |-> 2 * x, half |-> x \div 2]
Live == []<>(x = 2)
====
