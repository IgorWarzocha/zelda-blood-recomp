# Required driver admission ownership

Run33's required 5,819-word request waited explicitly for 230.465 seconds before
driver entry while 631 other calls were admitted and 433 finite cohorts drained.
203 intervening calls belonged to the same class. The complete actual source/log
join is preserved at commit dcf874cf00d3fcba3903cf6db1a139a5b4c03b27 under
build/diagnostics/run33-admission-policy-20261117.

The platform change assigns one stable ticket at the first required poll and
retains it through retries. A drained cohort hands ownership to the oldest
required request; an open cohort hands its next eligible slot to the oldest
matching request. Existing memory and cohort predicates remain authoritative.

The failed poll saves its wake revision under the admission mutex. The new
bounded wait rechecks that revision under the same mutex before parking.
Completion and registration changes can therefore wake the original request
without a lost notification. The separate VK consumer is required to replace
its fixed sleep; timeout still supplies the original cancellation/external
headroom observation bound.

ownership.json records cleanup on grants, errors, demotion and drop, the exact
source blobs, and remaining limits. Only formatting, diff review and real
captured evidence informed this source checkpoint. Root owns build and startup
validation. No throughput, FPS or forest-success result is claimed.
