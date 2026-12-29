---- MODULE instance_property_get_spec_Inner ----
EXTENDS Naturals
VARIABLES n
Spec == n = 0 /\ [][n' = n + 1]_n /\ [](n < 5)
====
