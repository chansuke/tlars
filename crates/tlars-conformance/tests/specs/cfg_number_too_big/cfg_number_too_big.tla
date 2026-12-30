---- MODULE cfg_number_too_big ----
\* TLC reads a number in the cfg with Integer.parseInt, whose exception nothing in the cfg
\* parser catches.
CONSTANT N
VARIABLE x
Init == x = N
Next == x' = x
====
