use graphon_deform::{
    rods::{
        rod_centerline_energy, HairSimulationComponent, RodChain, RodComponent, RodRootPose,
    },
    solver::{step_params::StepOptions, uniforms::{Capsule, LEGACY_CAPSULE_SET_CAPACITY}},
};

fn curved_chain() -> RodChain {
    RodChain::new(vec![
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    ])
}

#[test]
fn arbitrary_rest_curvature_has_zero_centerline_energy() {
    let component = RodComponent::default();
    let prepared = component.prepare(&[curved_chain()]).unwrap();
    assert_eq!(prepared.mesh.rod_segs.len(), 2);
    assert_eq!(prepared.mesh.rod_bends.len(), 1);
    assert_eq!(prepared.mesh.rod_twist_links, vec![[0, 1]]);
    assert_eq!(
        prepared.mesh.rod_ribbon_nodes,
        vec![[0, 0, 1, 0], [0, 1, 2, 1], [1, 2, 2, 1]]
    );
    assert_eq!(prepared.mesh.rod_ribbon_u, vec![0.0, 0.5, 1.0]);
    assert_eq!(prepared.mesh.pinned[0], 1.0);
    assert!(prepared.mesh.positions.iter().all(|position| position[3] > 0.0));

    let rest = prepared.mesh.rod_bend_rest[0];
    let energy = rod_centerline_energy(
        [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]],
        [1.0, 1.0],
        [f64::from(rest[0]), f64::from(rest[1]), f64::from(rest[2])],
        f64::from(component.stretch_stiffness),
        f64::from(component.bend_stiffness),
    )
    .unwrap();
    assert!(energy.abs() < 1.0e-12);

    let stretched = rod_centerline_energy(
        [[0.0, 0.0, 0.0], [0.0, 1.2, 0.0], [1.0, 1.2, 0.0]],
        [1.0, 1.0],
        [f64::from(rest[0]), f64::from(rest[1]), f64::from(rest[2])],
        f64::from(component.stretch_stiffness),
        f64::from(component.bend_stiffness),
    )
    .unwrap();
    assert!(stretched > energy);
}

#[test]
fn segment_directors_are_orthogonal_and_authored_twist_is_preserved() {
    let chain = RodChain {
        points: vec![
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 2.0, 0.0],
        ],
        directors: vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
    };
    let prepared = RodComponent::default().prepare(&[chain]).unwrap();
    for director in &prepared.mesh.rod_rest_director {
        assert!(director[1].abs() < 1.0e-6);
        let length = (director[0] * director[0]
            + director[1] * director[1]
            + director[2] * director[2])
            .sqrt();
        assert!((length - 1.0).abs() < 1.0e-5);
    }
    let rest_twist = prepared.mesh.rod_twist_meta[0][0].abs();
    assert!((rest_twist - std::f32::consts::FRAC_PI_2).abs() < 1.0e-4);
    assert_eq!(
        prepared.mesh.rod_rest_director[0][3],
        RodComponent::default().twist_stiffness
    );
    assert_eq!(
        prepared.mesh.rod_rest_director[1][3],
        RodComponent::default().twist_stiffness
    );
}

#[test]
fn root_targets_cover_positions_and_material_directors() {
    let prepared = RodComponent::default()
        .prepare(&[
            curved_chain(),
            RodChain::new(vec![[2.0, 0.0, 0.0], [2.0, 1.0, 0.0]]),
        ])
        .unwrap();
    let poses = [
        RodRootPose {
            position: [10.0, 20.0, 30.0],
            director: [1.0, 0.0, 0.0],
        },
        RodRootPose {
            position: [-2.0, 4.0, 6.0],
            director: [0.0, 0.0, 1.0],
        },
    ];
    let (positions, directors) = prepared.root_targets(&poses).unwrap();
    assert_eq!(positions.len(), prepared.mesh.positions.len());
    assert_eq!(directors.len(), prepared.mesh.rod_segs.len());
    assert_eq!(positions[prepared.root_vertices[0] as usize], [10.0, 20.0, 30.0, 1.0]);
    assert_eq!(positions[prepared.root_vertices[1] as usize], [-2.0, 4.0, 6.0, 1.0]);
    assert_eq!(
        positions.iter().filter(|target| target[3] > 0.5).count(),
        2
    );
    assert!((directors[prepared.root_segments[0] as usize][0] - 1.0).abs() < 1.0e-6);
}

#[test]
fn rod_component_configures_shared_step_without_bypassing_scheduler() {
    let component = RodComponent {
        linear_damping: 0.7,
        wind_drag: 0.31,
        friction: 0.44,
        contact_radius: 0.025,
        self_collision: false,
        ..RodComponent::default()
    };
    let mut options = StepOptions::default();
    component.configure_step(&mut options, [3.0, 1.0, -2.0]);
    assert!((options.damping - 0.7).abs() < 1.0e-6);
    assert_eq!(options.wind, [3.0, 1.0, -2.0]);
    assert!((options.wind_drag - 0.31).abs() < 1.0e-6);
    assert!((options.friction - 0.44).abs() < 1.0e-6);
    assert!((options.contact_radius - 0.025).abs() < 1.0e-6);
    assert!(!options.enable_ee);
    assert!(options.use_pin_targets);
}

#[test]
fn hair_component_inflates_animated_body_capsules() {
    let hair = HairSimulationComponent::default();
    let capsule = Capsule {
        p0_r: [0.0, 0.0, 0.0, 0.10],
        p1_pad: [0.0, 1.0, 0.0, 0.0],
        vel: [1.0, 0.0, 0.0, 0.0],
        angular: [0.0; 4],
    };
    let set = hair.character_capsules(&[capsule]).unwrap();
    assert_eq!(set.count, 1);
    assert!(
        (set.caps[0].p0_r[3] - (0.10 + hair.body_collision_margin)).abs() < 1.0e-6
    );
    assert_eq!(set.caps[0].vel, capsule.vel);
    assert!(hair
        .character_capsules(&vec![capsule; LEGACY_CAPSULE_SET_CAPACITY + 1])
        .is_err());
}

#[test]
fn invalid_rods_are_rejected() {
    assert!(RodComponent {
        twist_stiffness: f32::NAN,
        ..RodComponent::default()
    }
    .validate()
    .is_err());
    assert!(RodComponent::default()
        .prepare(&[RodChain::new(vec![[0.0, 0.0, 0.0]])])
        .is_err());
    assert!(RodComponent::default()
        .prepare(&[RodChain::new(vec![
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0]
        ])])
        .is_err());
}


#[test]
fn root_orientation_pin_is_independent_from_position_pin() {
    let component = RodComponent {
        pin_roots: false,
        pin_root_orientation: true,
        ..RodComponent::default()
    };
    let prepared = component.prepare(&[curved_chain()]).unwrap();
    assert_eq!(prepared.mesh.pinned[0], 0.0);
    assert_eq!(prepared.mesh.rod_seg_meta[0][3], 1.0);
}


#[test]
fn variable_length_chains_build_independent_ribbon_maps() {
    let prepared = RodComponent::default()
        .prepare(&[
            RodChain::new(vec![[0.0, 0.0, 0.0], [0.0, 1.0, 0.0]]),
            RodChain::new(vec![
                [2.0, 0.0, 0.0],
                [2.0, 1.0, 0.0],
                [2.0, 2.0, 0.0],
                [2.0, 3.0, 0.0],
            ]),
        ])
        .unwrap();
    assert_eq!(prepared.mesh.rod_ribbon_nodes.len(), 6);
    assert_eq!(prepared.mesh.rod_ribbon_u, vec![0.0, 1.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0]);
    assert_eq!(prepared.mesh.rod_ribbon_nodes[0], [0, 0, 1, 0]);
    assert_eq!(prepared.mesh.rod_ribbon_nodes[1], [0, 1, 1, 0]);
    assert_eq!(prepared.mesh.rod_ribbon_nodes[2], [2, 2, 3, 1]);
    assert_eq!(prepared.mesh.rod_ribbon_nodes[5], [4, 5, 5, 3]);
    assert_eq!(prepared.chain_ranges.len(), 2);
    assert_eq!(prepared.chain_ranges[0].ribbon_draw_range(), Some((0, 4)));
    assert_eq!(prepared.chain_ranges[1].ribbon_draw_range(), Some((4, 8)));
}
