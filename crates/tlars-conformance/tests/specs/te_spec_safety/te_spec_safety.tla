---- MODULE te_spec_safety ----
EXTENDS Naturals, Sequences
CONSTANTS N, Procs, Other
VARIABLES x, owner, log, rec
Init == /\ x = 0
        /\ owner \in Procs
        /\ log = <<>>
        /\ rec = [a |-> "s\"q", b |-> {1, 2}]
Next == /\ x < N
        /\ x' = x + 1
        /\ owner' = owner
        /\ log' = Append(log, x)
        /\ rec' = [rec EXCEPT !.a = "t"]
Inv == x < 2
====
