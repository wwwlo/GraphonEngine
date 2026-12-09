use glam::{Quat,Vec3};
use graphon_deform::{collision::{CollisionFilter,ContactMaterial},coupling::{RigidHistory,QueryBounds,CharacterProxy}};
fn character(id:u64,x:f32)->CharacterProxy{
    CharacterProxy{entity_id:id,position:Vec3::new(x,0.,0.),rotation:Quat::IDENTITY,radius:0.5,half_height:0.8,linear_velocity:Vec3::X,angular_velocity:Vec3::Y,friction:0.5,collision_layer:0,layer_mask:0xffff}
}
#[test]
fn rigid_history_interpolates_and_removes(){
    let mut history=RigidHistory::default();
    history.capture_snapshots(0.,[character(1,0.).snapshot(),character(2,1.).snapshot()]).unwrap();
    let mut next=character(1,2.);next.rotation=Quat::from_rotation_y(1.);
    next.linear_velocity=Vec3::X*3.;
    history.capture_snapshots(1.,[next.snapshot()]).unwrap();
    let sample=history.sample(0.5).unwrap();
    assert_eq!(sample.len(),1);
    assert!((sample[0].position.x-1.).abs()<1e-6);
    assert!((sample[0].linear_velocity.x-2.).abs()<1e-6);
    assert!(sample[0].rotation.dot(Quat::from_rotation_y(0.5)).abs()>0.9999);
    history.invalidate_previous(1);
    assert_eq!(history.sample(0.5).unwrap()[0].position.x,2.);
}
#[test]
fn selects_nearby_and_excludes_owner(){
    let mut history=RigidHistory::default();
    history.capture_snapshots(0.,[character(1,0.).snapshot(),character(2,100.).snapshot(),character(3,1.).snapshot()]).unwrap();
    let bounds=QueryBounds{min:Vec3::splat(-0.2),max:Vec3::splat(0.2),margin:0.1};
    let packed=history.pack_at(0.,CollisionFilter{owner_entity:Some(3),..Default::default()},ContactMaterial::default(),bounds).unwrap();
    assert_eq!(packed.params.count,1);
    assert_eq!(packed.colliders.len(),1);
}
#[test]
fn rejects_duplicate_time_and_invalid_bounds(){
    let mut history=RigidHistory::default();
    history.capture_snapshots(1.,[character(1,0.).snapshot()]).unwrap();
    assert!(history.capture_snapshots(1.,[character(1,1.).snapshot()]).is_err());
    assert!(QueryBounds{min:Vec3::ONE,max:Vec3::ZERO,margin:0.}.validate().is_err());
}
