---- MODULE instance_property_not_boolean_Inner ----
EXTENDS Naturals
VARIABLES n
Num(k) == IF k = 2 THEN k ELSE TRUE
Spec == n = 0 /\ [](Num(n))
====
