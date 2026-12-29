---- MODULE coverage_instance_shared_Ring ----
EXTENDS Naturals
CONSTANT size
VARIABLE slot
Last == size - 1
Index(i) == i % size
Empty == slot = Last - Last
Write(v) == slot' = (slot + v) % size
====
