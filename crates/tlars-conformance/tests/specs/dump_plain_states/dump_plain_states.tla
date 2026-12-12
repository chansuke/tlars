---- MODULE dump_plain_states ----
EXTENDS Naturals
VARIABLES x, y
Init == x \in {0, 1} /\ y = "a"
A == x' = x + 1 /\ y' = y
B == x' = x /\ y' = IF y = "a" THEN "b" ELSE "a"
Next == A \/ B
Small == x < 3
====
