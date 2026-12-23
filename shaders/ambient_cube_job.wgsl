// Compatibility order used by the legacy, non-Hybrid clipmap.
fn ac_update_slot(group:u32,sequence:u32)->u32 {
    let seq=sequence*32u+group;
    return (seq%3u)*AC_STRIDE_LEVEL+(((seq/3u)*313u)&511u);
}
