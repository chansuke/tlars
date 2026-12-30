---- MODULE instance_level_error_once ----
\* Two checks of an INSTANCE reject a variable substituted for a constant that the module
\* uses in an ASSUME: one names the level of the constant, an int, the other the module's
\* constraint, an Integer. SANY drops the second message, which equals the first.
EXTENDS Naturals
VARIABLE x
M == INSTANCE instance_level_error_once_Lib WITH size <- x, slot <- x
Init == x = 0
Next == x' = M!Limit
====
