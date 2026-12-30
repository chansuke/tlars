---- MODULE instance_level_error_once_Lib ----
EXTENDS Naturals
CONSTANT size
VARIABLE slot
ASSUME size \in 0..9
Limit == size + 1
====
