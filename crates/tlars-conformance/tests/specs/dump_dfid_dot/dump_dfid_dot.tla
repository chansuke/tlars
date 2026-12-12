---- MODULE dump_dfid_dot ----
\* TLC's DFID worker picks initial states and successors with an unseeded random
\* generator, so the order of the dump is fixed only when there is nothing to pick from.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 4
====
