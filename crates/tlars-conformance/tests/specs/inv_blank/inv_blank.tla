---- MODULE inv_blank ----
VARIABLE x
\* TLC makes no operator of a blank -inv expression, and then uses it.
Init == x = 0
Next == x' = x
====
