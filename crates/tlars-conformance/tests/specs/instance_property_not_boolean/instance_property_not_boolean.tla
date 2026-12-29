---- MODULE instance_property_not_boolean ----
EXTENDS Naturals
VARIABLES x
Init == x = 0
Next == x < 3 /\ x' = x + 1
M == INSTANCE instance_property_not_boolean_Inner WITH n <- x + 0
Prop == M!Spec
====
