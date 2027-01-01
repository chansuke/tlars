---- MODULE dump_dot_alias_difftrace ----
\* Under -difftrace the label of a successor holds only the ALIAS fields that changed, so the
\* ALIAS is evaluated for both states of the step, the successor first. Where the successor's
\* is not a record, the predecessor's is not evaluated at all.
EXTENDS Naturals, TLC
VARIABLES x, y
Init == x = 0 /\ y = 0
Next == x < 4 /\ x' = x + 1 /\ y' = x \div 2
Shown == IF PrintT(<<"alias", x>>) /\ x = 3 THEN <<x, y>> ELSE [half |-> y, whole |-> x, same |-> "s"]
====
