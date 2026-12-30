// Stable tokens are losslessly packed only when the full draw ranges fit.
// Full-width mode retains the original interleaved depth/token wire layout.
// Compact pixels own K depth words followed by K/lanes token words; K is
// divisible by lanes, so adjacent pixels never share an atomic word.
fn graphon_slot_read(pixel: u32, slot: u32, k: u32, lanes: u32) -> vec2u {
    if lanes == 1u {
        let i = (pixel * k + slot) * 2u;
        return vec2u(atomicLoad(&graphon_hybrid_slots[i]), atomicLoad(&graphon_hybrid_slots[i + 1u]));
    }
    let base = pixel * (k + k / lanes);
    let bits = 32u / lanes;
    let packed = atomicLoad(&graphon_hybrid_slots[base + k + slot / lanes]);
    return vec2u(atomicLoad(&graphon_hybrid_slots[base + slot]),
                 extractBits(packed, (slot % lanes) * bits, bits));
}

fn graphon_slot_write(pixel: u32, slot: u32, k: u32, lanes: u32, key: vec2u) {
    if lanes == 1u {
        let i = (pixel * k + slot) * 2u;
        atomicStore(&graphon_hybrid_slots[i], key.x);
        atomicStore(&graphon_hybrid_slots[i + 1u], key.y);
        return;
    }
    let base = pixel * (k + k / lanes);
    atomicStore(&graphon_hybrid_slots[base + slot], key.x);
    let addr = base + k + slot / lanes;
    let bits = 32u / lanes;
    let shift = (slot % lanes) * bits;
    // Exactly one writer owns each subword (atomic append, or one rank
    // invocation per pixel). Neighbors may change only OTHER lanes between
    // this load and XOR: the delta replaces our lane without clearing theirs.
    let old = extractBits(atomicLoad(&graphon_hybrid_slots[addr]), shift, bits);
    atomicXor(&graphon_hybrid_slots[addr], (old ^ key.y) << shift);
}
