---- MODULE inv_names_a_definition ----
\* An -inv expression that is the name of a definition checks that definition, under its name.
EXTENDS Naturals
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
Small == x < 2
====
