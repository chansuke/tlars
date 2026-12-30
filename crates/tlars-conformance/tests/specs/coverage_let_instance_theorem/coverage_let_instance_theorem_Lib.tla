---- MODULE coverage_let_instance_theorem_Lib ----
EXTENDS Naturals
CONSTANT size
VARIABLE slot
ASSUME Bounded == size \in 0..9
Double(i) == i + i
Limit == size + 1
Assign == slot' = (Double(slot) + 1) % Limit
THEOREM Even == \A i \in 0..size : Double(i) % 2 = 0
THEOREM Step == Assign
====
