# Driver cohort admission failure

The normal source revision for this capture is `221c4796ad3674b2c0158b1c223eb621ec16b8e7`. The run selected native graphics pipeline libraries. It reached the preparation timeout without a first guest present. The run's memory-event delta contains no OOM kill.

One open driver cohort admitted 156 jobs from graphics size classes 8, 9, 10 and 11. Its measured cgroup charge growth was 13,587,042,304 bytes. The old learner rounded that aggregate to 13,690,208,256 bytes and raised every participating class's individual estimate to that amount. Later waits requested that same credit for programs ranging from 12,120 to 329,746 words, including waits with no active driver calls and no reserved bytes.

The following single-driver cohorts had smaller observed growth, including 2.50 GB for class 10 and 5.27 GB, 7.49 GB and 3.28 GB for class 11. Those observations did not lower the earlier aggregate maximum. These are whole-cgroup observations, not measurements of memory attributable to an individual job.

The source change closes each homogeneous cohort on its first return or observed pressure. Each class keeps its own concurrency window. A one-member cohort can raise the class's individual envelope. Multi-member growth instead records an aggregate concurrency constraint. A cohort that grows beyond its summed reservations returns its class to a serial observation window. Every admitted call keeps its original credits through actual return.

`driver-cohort-learning.json` contains exact executable and input identities, the raw-log hash, membership counts, complete cohort records, representative waits and kernel memory counters. `driver-cohort-learning.py` reproduces the receipt from the retained real capture. Its wait rows are each request's last logged zero-active wait, not a claim that all those requests were pending simultaneously.

Source validation is limited to diff checks and inspection. The integrating owner retains responsibility for the desktop build and another real native-library preparation run. No post-change performance or gameplay result is claimed here.
