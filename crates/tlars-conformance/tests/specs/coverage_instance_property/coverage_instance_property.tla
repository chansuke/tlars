---- MODULE coverage_instance_property ----
\* Coverage of a PROPERTY that is an instantiated module's: TLC wraps each implied initial
\* predicate, implied action and invariant it takes from the formula in the substitution
\* nodes it went through (Specs.addSubsts), locates them there, and binds the substitutions
\* each time it evaluates them.
EXTENDS Naturals
VARIABLES x, y
Init == x = 0 /\ y = 1
Next == \/ x < y /\ x' = x + 1 /\ UNCHANGED y
        \/ x = y /\ y < 3 /\ x' = 0 /\ y' = y + 1
        \/ x = 3 /\ UNCHANGED <<x, y>>
M == INSTANCE coverage_instance_property_Counter WITH n <- x, limit <- y + 1
Prop == M!Spec
====
