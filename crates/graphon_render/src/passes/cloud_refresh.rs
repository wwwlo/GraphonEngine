//! Choose storage lanes for the two shutter samples. The GPU averages the
//! lanes symmetrically, so their time order does not affect the result.
pub(crate) fn shutter_lanes<T: PartialEq>(mut wanted: [T; 2], resident: Option<&[T; 2]>) -> [T; 2] {
    if let Some(old) = resident {
        let unchanged = usize::from(wanted[0] == old[0]) + usize::from(wanted[1] == old[1]);
        let swapped = usize::from(wanted[0] == old[1]) + usize::from(wanted[1] == old[0]);
        if swapped > unchanged {
            wanted.swap(0, 1);
        }
    }
    wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_refresh_reuses_only_an_identical_shutter_endpoint() {
        let old = [(-1, 0), (1, 0)];
        let next = [(1, 0), (3, 0)];
        assert_eq!(shutter_lanes(next, Some(&old)), [(3, 0), (1, 0)]);
        // Changed inputs, a discontinuity or an aborted submission: no reuse.
        let edited = [(1, 1), (3, 1)];
        assert_eq!(shutter_lanes(edited, Some(&old)), edited);
        assert_eq!(shutter_lanes(next, None), next);
        assert_eq!(
            shutter_lanes([(5, 0), (7, 0)], Some(&old)),
            [(5, 0), (7, 0)]
        );
    }
}
