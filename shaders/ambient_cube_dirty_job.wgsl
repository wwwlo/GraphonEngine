// The GPU scheduler emits only unclassified/nonterminal cells in the current window.
struct AcJobs {slots:array<u32,32>}
@group(1) @binding(15) var<storage,read> ac_jobs:AcJobs;
fn ac_update_slot(group:u32,sequence:u32)->u32 {return ac_jobs.slots[group];}
