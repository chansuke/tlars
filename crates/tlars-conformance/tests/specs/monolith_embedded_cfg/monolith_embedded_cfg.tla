---- MODULE monolith_embedded_cfg ----
EXTENDS Naturals, monolith_embedded_cfg_Helpers
CONSTANT Limit
VARIABLE x
Init == x = Start
Next == x' = Step(x)
Inv == x < Limit
====

---- MODULE monolith_embedded_cfg_Helpers ----
EXTENDS Naturals
Start == 1
Step(n) == n * 2
====

---- CONFIG monolith_embedded_cfg ----
CONSTANT Limit = 10
INIT Init
NEXT Next
INVARIANT Inv \* the comment ends the file without a newline
====
