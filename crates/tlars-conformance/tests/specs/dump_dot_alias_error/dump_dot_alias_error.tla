---- MODULE dump_dot_alias_error ----
\* The label of x = 2 cannot be formatted, which ends the search. What was written of its
\* node stays in the file, and the re-run that collects the nested expressions writes the
\* edges of the step again.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x < 4 /\ x' = x + 1
Shown == [_format |-> IF x = 2 THEN 3 ELSE "%s=%s", y |-> x]
====
