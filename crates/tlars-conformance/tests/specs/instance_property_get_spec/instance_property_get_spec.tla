---- MODULE instance_property_get_spec ----
EXTENDS Naturals, TLC, TLCExt
VARIABLES x
Init == x = 0
Next == /\ x < 1
        /\ x' = x + 1
        /\ PrintT(TLCGet("spec").impliedinits)
        /\ PrintT(TLCGet("spec").impliedactions)
        /\ PrintT(TLCGet("spec").invariants)
M == INSTANCE instance_property_get_spec_Inner WITH n <- x
Prop == M!Spec
====
