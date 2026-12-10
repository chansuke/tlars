---- MODULE inv_print_not_folded ----
\* The generated module is not in the module table, so its constant-level operator is not
\* evaluated before the search: it prints once per state checked.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
====
