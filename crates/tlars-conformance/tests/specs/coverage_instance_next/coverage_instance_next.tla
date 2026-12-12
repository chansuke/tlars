---- MODULE coverage_instance_next ----
\* Coverage of a next-state relation that is an instantiated module's: TLC keeps the
\* substitution node as one action and binds the substitutions each time it evaluates it.
VARIABLES x, y
M == INSTANCE coverage_instance_next_Counter WITH n <- x, limit <- y
Init == x = 0 /\ y = 2
Next == M!Next
Inv == M!Ok
====
