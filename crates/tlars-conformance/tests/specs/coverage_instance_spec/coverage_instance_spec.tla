---- MODULE coverage_instance_spec ----
\* Coverage of a SPECIFICATION that is an instantiated module's: TLC wraps the initial
\* predicate and the next-state relation in the substitution nodes it went through
\* (Specs.addSubsts), and binds the substitutions each time it evaluates them.
EXTENDS Naturals
VARIABLES x, y
M == INSTANCE coverage_instance_spec_Counter WITH n <- x, limit <- y
Spec == M!Spec
Inv == x <= 4
====
