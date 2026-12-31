//! Source vs instance inspection. Actions address a stable template ID + typed
//! Set path, never a row index. Revert changes just that field in the live payload.
use super::*;
use std::collections::BTreeSet;
mod audio_sources;
pub(crate) use audio_sources::PrefabAudioChange;

impl EditorSession {
    pub(crate) fn revert_prefab_property(&mut self, world:&mut World, instance:usize, node:u64, path:&str) -> Result<(),String>{
        if world.playing {return Err("Revert недоступен во время Play".into())}
        let property=world.prefab_property(instance,node,path)?;
        let inst=&world.prefab_instances[instance];
        let link=crate::world::PrefabLink{instance_id:inst.instance_id,template_id:node};
        let sid=crate::scene::derived_id(link.instance_id,node);
        let (slot,before)=world.entity_slots_of(&[sid]).pop().ok_or("Сущность отсутствует")?;
        let patches_before=inst.patches.clone();
        // Transform setters operate on matrices at runtime. Start from the live
        // authored TRS (including unrecorded sibling axes and the instance frame),
        // not an old matrix built only from the override list.
        let effective = if path.starts_with("transform.") || path == "decal.diameter" {
            let frame = world.instance_trs(inst.instance_id);
            if !frame.is_finite() || !frame.inverse().is_finite() {
                return Err("Cannot revert a transform in a singular instance frame".into());
            }
            let mut live = world.instance_content_scene(inst);
            live.set_entity_value(node,path,&property.inherited,&world.assets);
            live
        } else {
            let mut src = inst.template.clone();
            src.apply_spawn_patches(&property.remaining, &world.assets)?;
            src
        };
        let explicit=effective.objects.iter().find(|o|o.id==node).map(|o|o.surfaces.iter().map(|s|s.index).collect()).unwrap_or_default();
        let source=world.prefab_entity_from_revision(link, Some(&effective)).ok_or("Тип ноды не поддерживает Revert")?;
        let mut after=before.clone();
        transfer_field(&mut after,source,path,&explicit)?;
        let cmd=Command::Batch {cmds:vec![Command::PatchEdit {slot,before,after,instance,patches_before,patches_after:property.remaining}]};
        apply_command(world,&cmd,false)?;
        self.push(cmd);
        Ok(())
    }
}

fn transfer_field(dst:&mut EntityValue, src:EntityValue,path:&str,explicit:&BTreeSet<u32>)->Result<(),String> {
    match (dst,src) {
        (EntityValue::Object(d), EntityValue::Object(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "name" => d.name = s.name.clone(),
                "physics" => d.physics = s.physics.clone(),
                "grass" => d.grass = s.grass.clone(),
                "scatter" => d.scatter = s.scatter.clone(),
                "layer" => d.layer = s.layer.clone(),
                "transparent" => d.instance.transparent = s.instance.transparent.clone(),
                "cast_shadows" => d.instance.cast_shadows = s.instance.cast_shadows.clone(),
                "enabled" => d.enabled = s.enabled.clone(),
                "mesh.lod_override" => d.instance.lod_override = s.instance.lod_override.clone(),
                p if p.starts_with("component/") => {
                    use crate::scene::ComponentProperties;
                    let value = s.component_property(p).ok_or("Исходное значение компонента недоступно")?;
                    let restore = p.strip_prefix("component/graph_").and_then(|op|op.split_once('/')).map(|(_,slot)|format!("component/graph_restore/{slot}"));
                    let restore_order = p.starts_with("component/graph_remove/");
                    d.set_component_property(restore.as_deref().unwrap_or(p), &value).ok_or("Не удалось восстановить поле компонента")?;
                    if restore_order {crate::scene::restore_prefab_graph_order(d,&s,p);}
                }
                "sound_surfaces" => d.sound_surfaces = s.sound_surfaces.clone(),
                "footsteps" => d.footsteps = s.footsteps.clone(),
                "interactable" => d.interactable = s.interactable.clone(),
                "gameplay" => d.gameplay = s.gameplay.clone(),
                "gameplay.overrides" => d.gameplay = s.gameplay.clone(),
                "script_params" => d.script_params = s.script_params.clone(),
                "behavior_graph" => d.behavior_graph = s.behavior_graph.clone(),
                p if p.starts_with("transform.") => { d.local=s.local; d.instance.transform=s.instance.transform; }
                "mesh.source" => { d.instance.mesh=s.instance.mesh; d.instance.lod_override=s.instance.lod_override; d.instance.morph_weights=s.instance.morph_weights; d.instance.surface_mats=s.instance.surface_mats; }
                p if p.starts_with("material.params.") => {
                    let k=&p["material.params.".len()..];
                    let copy = |dst:&mut BTreeMap<String,SgParamValue>| { if let Some(v)=s.instance.sg_params.get(k) { dst.insert(k.into(),v.clone()); } else { dst.remove(k); } };
                    copy(&mut d.instance.sg_params);
                    for (id, slot) in &mut d.instance.surface_mats { if !explicit.contains(id) {copy(&mut slot.sg_params);} }
                }
                p if p.starts_with("material.surface_cull.") => {
                    let idx=p["material.surface_cull.".len()..].parse::<u32>().map_err(|_|"Неверный индекс поверхности")?;
                    match (d.instance.surface_mats.get_mut(&idx),s.instance.surface_mats.get(&idx)) {
                        (Some(dst), Some(src)) => dst.material.cull=src.material.cull,
                        (None, Some(src)) => {d.instance.surface_mats.insert(idx,src.clone());}
                        (Some(_),None) => {d.instance.surface_mats.remove(&idx);}
                        (None,None)=>{}
                    }
                }
                p if p.starts_with("material.") => {
                    let src = s.instance.material;
                    let update=|dst:&mut graphon_render::snapshot::MaterialSnapshot|->Result<(),String>{ match p {
                        "material.albedo" => dst.albedo=src.albedo,
                        "material.roughness" => dst.roughness=src.roughness,
                        "material.metalness" => dst.metalness=src.metalness,
                        "material.emissive" => dst.emissive_intensity=src.emissive_intensity,
                        "material.checker" => dst.checker=src.checker,
                        "material.transmission" => dst.transmission=src.transmission,
                        "material.sss_gain" => dst.sss_gain=src.sss_gain,
                        "material.ior" => dst.ior=src.ior,
                        "material.cull" => dst.cull=src.cull,
                        "material.glass_depth" => dst.glass_depth=src.glass_depth,
                        "material.texture" => dst.texture=src.texture,
                        _=>return Err("Неизвестный параметр материала".into()),
                    } Ok(()) };
                    update(&mut d.instance.material)?;
                    for (id,slot) in &mut d.instance.surface_mats {if !explicit.contains(id) {update(&mut slot.material)?;}}
                }
                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        (EntityValue::Group(d), EntityValue::Group(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "name" => d.name = s.name.clone(),
                "reflection_plane" => d.reflection_plane = s.reflection_plane.clone(),
                "spline" => d.spline = s.spline.clone(),
                p if p.starts_with("transform.") => { d.local=s.local; d.transform=s.transform; }

                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        (EntityValue::Light(d), EntityValue::Light(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "name" => d.name = s.name.clone(),
                "light.color" => d.color = s.color.clone(),
                "light.intensity" => d.intensity = s.intensity.clone(),
                "light.cast_shadows" => d.cast_shadows = s.cast_shadows.clone(),
                "light.radius" => d.radius = s.radius.clone(),
                "light.spot" => d.spot = s.spot.clone(),
                p if p.starts_with("transform.") => { d.local=s.local; d.transform=s.transform; }

                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        (EntityValue::Emitter(d), EntityValue::Emitter(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "name" => d.name = s.name.clone(),
                "audio.buffer" => d.buffer = s.buffer.clone(),
                "audio.bus" => d.bus = s.bus,
                "audio.source.enabled" => d.source.enabled = s.source.enabled,
                "audio.source.play_on_awake" => d.source.play_on_awake = s.source.play_on_awake,
                "audio.source.spatial" => d.source.spatial = s.source.spatial,
                "audio.source.editor_autoplay" => d.source.editor_autoplay = s.source.editor_autoplay,
                "audio.source.spatialize_stereo" => d.source.spatialize_stereo = s.source.spatialize_stereo,
                "audio.gain" => d.gain = s.gain.clone(),
                "audio.pitch" => d.pitch = s.pitch.clone(),
                "audio.looping" => d.looping = s.looping.clone(),
                "audio.reference_distance" => d.reference_distance = s.reference_distance.clone(),
                "audio.max_distance" => d.max_distance = s.max_distance.clone(),
                "audio.send_reverb" => d.send_reverb = s.send_reverb.clone(),
                "audio.send_echo" => d.send_echo = s.send_echo.clone(),
                "audio.occlusion" => d.occlusion = s.occlusion.clone(),
                p if p.starts_with("transform.") => { d.local=s.local; d.transform=s.transform; }

                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        (EntityValue::Decal(d), EntityValue::Decal(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "decal.color" => d.snapshot.color = s.snapshot.color.clone(),
                "decal.alpha" => d.snapshot.alpha = s.snapshot.alpha.clone(),
                "decal.roughness" => d.snapshot.roughness = s.snapshot.roughness.clone(),
                "transform.pos" | "decal.diameter" => { d.local=s.local; d.snapshot.model=s.snapshot.model; d.snapshot.inv_model=s.snapshot.inv_model; }
                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        (EntityValue::Particles(d), EntityValue::Particles(s)) => {
            match path {
                "tags" => d.tags = s.tags,
                "name" => d.name = s.name.clone(),
                "particles.texture" => d.params.texture = s.params.texture.clone(),
                "particles.normal_texture" => d.params.normal_texture = s.params.normal_texture.clone(),
                "particles.flow_texture" => d.params.flow_texture = s.params.flow_texture.clone(),
                "particles.distortion_texture" => d.params.distortion_texture = s.params.distortion_texture.clone(),
                "particles.material" => d.params.material = s.params.material.clone(),
                p if p.starts_with("transform.") => { d.local=s.local; d.transform=s.transform; }
                "particles.params" => { let (texture,normal,flow,distortion,material)=(d.params.texture.take(),d.params.normal_texture.take(),d.params.flow_texture.take(),d.params.distortion_texture.take(),d.params.material.take()); d.params=s.params; (d.params.texture,d.params.normal_texture,d.params.flow_texture,d.params.distortion_texture,d.params.material)=(texture,normal,flow,distortion,material); }
                _ => return Err(format!("Свойство {path} не поддерживает выборочный Revert")),
            }
        }
        _ => return Err("Тип сущности изменился".into()),
    }
    Ok(())
}


#[derive(Clone)]
enum Row {
    Set {node:u64,path:String,base:String,local:String},
    Notice(String),
}
#[derive(Clone)]
struct DiffCache {
    patches:Vec<GesPatch>,
    bytes:Option<std::sync::Arc<[u8]>>,
    dependencies:BTreeMap<String,std::sync::Arc<[u8]>>,
    rows:Vec<Row>,
}

fn pretty(v:&serde_yaml_ng::Value)->String {
    serde_yaml_ng::to_string(v).unwrap_or_else(|_|format!("{v:?}")).trim().to_owned()
}

fn rows(world:&World,instance:usize)->Vec<Row> {
    let inst=&world.prefab_instances[instance];
    // Resolve the effective source only once per revision, not once per row.
    let mut resolved=inst.template.clone();
    if let Err(e)=resolved.apply_spawn_patches(&inst.patches,&world.assets) {return vec![Row::Notice(format!("Конфликт структуры: {e}"))]}
    let mut counts=BTreeMap::new();
    for p in &inst.patches {if let GesPatch::Set{node,prop,..}=p{*counts.entry((*node,prop.as_str())).or_insert(0usize)+=1;}}
    inst.patches.iter().map(|p| match p {
        GesPatch::Set{node,prop,value}=>match (inst.template.prefab_field(*node,prop), resolved.prefab_field(*node,prop)) {
            (Some(base),Some(local)) if base!=local && counts[&(*node,prop.as_str())]==1 =>Row::Set{node:*node,path:prop.clone(),base:pretty(&base),local:pretty(&local)},
            _=>Row::Notice(format!("Конфликт · {node}.{prop} = {}: путь неизвестен, повторяется, не изменён или отсутствует нода",pretty(value))),
        },
        GesPatch::Add{node,child}=> Row::Notice(format!("Структура · добавлена нода «{}» ({}) к {node}. Обрабатывается целиком.",child.name,child.id)),
        GesPatch::Remove{node}=> Row::Notice(format!("Структура · удалена нода {node}. Обрабатывается целиком.")),
    }).collect()
}

fn id()->egui::Id {egui::Id::new("prefab_instance_comparison")}
pub(crate) fn open(ctx:&egui::Context, world:&World, instance:u64) {
    ctx.data_mut(|d|{ d.insert_temp(id(),(world.scene_serial,instance)); d.remove::<std::sync::Arc<DiffCache>>(id().with("cache")); });
}

pub(crate) fn button(ui:&mut egui::Ui,world:&World,instance:u64)->bool {
    if ui.button("Сравнить изменения префаба…").clicked() { open(ui.ctx(),world,instance); true } else {false}
}

fn display_value(ui:&mut egui::Ui, label:&str, v:&str) {
    let text=v.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut iter=text.chars();
    let mut preview:String=iter.by_ref().take(96).collect();
    if iter.next().is_some(){preview.push('…');}
    ui.add(egui::Label::new(format!("{label}: {preview}")).wrap()).on_hover_text(v);
}

#[derive(Clone,Copy,PartialEq)]
enum Action {Apply, Revert}

fn actions(ui:&mut egui::Ui, enabled:bool)->(egui::Response,egui::Response) {
    ui.horizontal_wrapped(|ui|(
        ui.add_enabled(enabled,egui::Button::new("Применить")).on_hover_text("Записать только это свойство в исходный префаб"),
        ui.add_enabled(enabled,egui::Button::new("Вернуть")).on_hover_text("Снять только это изменение с экземпляра"),
    )).inner
}

pub(crate) fn show(ctx:&egui::Context,world:&mut World,session:&mut EditorSession) {
    use std::sync::Arc;
    let Some((serial,instance))=ctx.data(|d|d.get_temp::<(u64,u64)>(id())) else {return};
    let close=||ctx.data_mut(|d|{d.remove::<(u64,u64)>(id());d.remove::<Arc<DiffCache>>(id().with("cache"));});
    let Some(index)=world.instance_index(instance).filter(|_|serial==world.scene_serial) else {close();return};
    let inst=&world.prefab_instances[index];
    let cached=ctx.data(|d|d.get_temp::<Arc<DiffCache>>(id().with("cache")));
    let model=cached.filter(|c| {
        let same_bytes=match (&c.bytes,&inst.source_bytes) {(None,None)=>true,(Some(a),Some(b))=>Arc::ptr_eq(a,b),_=>false};
        same_bytes && c.patches==inst.patches && c.dependencies.len()==inst.source_dependencies.len() && c.dependencies.iter().all(|(k,a)|inst.source_dependencies.get(k).is_some_and(|b|Arc::ptr_eq(a,b)))
    }).unwrap_or_else(||{
        let result=Arc::new(DiffCache{patches:inst.patches.clone(),bytes:inst.source_bytes.clone(),dependencies:inst.source_dependencies.clone(),rows:rows(world,index)});
        ctx.data_mut(|d|d.insert_temp(id().with("cache"),result.clone()));result
    });
    let mut visible=true;
    let mut pending=None;
    egui::Window::new("Изменения экземпляра префаба").id(id().with("window")).open(&mut visible).resizable(true).default_size([500.0,430.0]).show(ctx,|ui|{
        ui.label(egui::RichText::new(&inst.source_path).strong());
        ui.label(format!("Экземпляр: {} · изменений: {}",inst.name,model.rows.len()));
        if model.rows.is_empty(){ui.weak("Нет локальных изменений");return}
        ui.separator();
        egui::ScrollArea::vertical().id_salt(("prefab_changes",instance)).auto_shrink([false,false]).show(ui,|ui|{
            for (i,row) in model.rows.iter().enumerate(){ui.push_id(i,|ui|{match row {
                Row::Notice(text)=>{ui.add(egui::Label::new(egui::RichText::new(text).color(ui.visuals().warn_fg_color)).wrap());}
                Row::Set{node,path,base,local}=>{
                    let sid=crate::scene::derived_id(instance,*node);
                    let name=world.entity_name_of(sid).unwrap_or_else(||node.to_string());
                    ui.add(egui::Label::new(egui::RichText::new(format!("{name} · {path}")).strong()).wrap()).on_hover_text(format!("ID ноды шаблона: {node}"));
                    display_value(ui,"В шаблоне",base); display_value(ui,"В экземпляре",local);
                    let (apply,revert)=actions(ui,!world.playing);
                    if apply.clicked(){pending=Some((Action::Apply,*node,path.clone()));}
                    if revert.clicked(){pending=Some((Action::Revert,*node,path.clone()));}
                }
            } ui.separator();});}
        });
    });
    if !visible{close();}
    if let Some((action,node,path))=pending {
        match action {
            Action::Apply=>session.finish_prefab_apply(world.apply_prefab_property(index,node,&path)),
            Action::Revert=>if let Err(e)=session.revert_prefab_property(world,index,node,&path) {session.add_toast(crate::toast::Kind::Error,e);}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefab_property_actions_are_visible_at_narrow_and_normal_widths() {
        for width in [250.0,610.0] {
            let ctx=egui::Context::default();
            let raw=egui::RawInput{ screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,190.0))), ..Default::default() };
            let mut out=ctx.run_ui(raw,|ctx|{
                egui::CentralPanel::default().show(ctx,|ui|{
                    display_value(ui,"В шаблоне","Старое значение");
                    display_value(ui,"В экземпляре","Новое значение");
                    let (apply,revert)=actions(ui,true);
                    for r in [apply,revert] { assert!(r.enabled() && ui.clip_rect().contains_rect(r.rect)); }
                    let (apply,revert)=actions(ui,false); assert!(!apply.enabled()&&!revert.enabled());
                });
            });
            out.textures_delta.clear();
        }
    }
}
