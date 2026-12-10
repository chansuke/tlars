---- MODULE postcondition_cli_before_cfg ----
\* -postCondition is checked before the cfg's POSTCONDITION, so its violation is the one reported.
EXTENDS Naturals, TLC
VARIABLE x
Init == x = 0
Next == x' = (x + 1) % 3
CfgPost == TLCGet("stats").distinct = 99
====
