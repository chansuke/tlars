---- MODULE postcondition_cli_helper ----
EXTENDS Naturals, TLC
CliPost == TLCGet("stats").distinct = 98
====
