---- MODULE domain_interval_source ----
VARIABLE x
\* The domain of a tuple is an interval that knows the DOMAIN it came from, so a failed
\* membership test in it is reported with a fingerprint stack trace.
Init == x = <<1, 2>>
Next == x' = x
Inv == "a" \notin DOMAIN x
====
