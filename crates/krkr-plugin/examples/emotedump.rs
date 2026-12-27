use std::collections::HashMap;
use std::rc::Rc;
use emote::file::EmoteFile;
use emote::geometry::EmoteRenderMethod;
use emote::math::{emote_ortho, Matrix4};
use krkr_plugin::emoteplayer::SoftEmoteHost;
use emote::runtime::{EmoteEngine, EmoteLimit, EmoteMaskPool, TARGET_MAIN};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    let data = std::fs::read(path).unwrap();
    let mut f = EmoteFile::new();
    match f.load(&data, false) {
        Ok(()) => {}
        Err(e) => { println!("LOAD FAILED: {}", e); std::process::exit(1); }
    }
    println!("spec={:?} version={} screen={},{} {}x{} chara_h={} scale={} zmax={} sync={} base={}/{} motionFile={} mirror={}",
        f.spec, f.version, f.screen_x, f.screen_y, f.screen_width, f.screen_height, f.chara_height, f.scale, f.z_max, f.sync_time, f.base_chara, f.base_motion, f.is_motion_file, f.is_mirror);
    println!("objects={} motions={} timelines={} vars={} eyes={} selectors={} bust={} hair={} parts={}",
        f.objects.len(), f.motions.len(), f.timelines.len(), f.variable_names.len(), f.eye_controls.len(), f.selectors.len(), f.bust_controls.len(), f.hair_controls.len(), f.parts_controls.len());
    for o in f.objects.iter().take(8) {
        let ms: Vec<&str> = o.motions.iter().map(|(n,_)| n.as_str()).collect();
        println!("  obj {:?} type={} motions[{}]={:?}", o.name, o.r#type, ms.len(), &ms[..ms.len().min(8)]);
    }
    for (i, s) in f.sources.iter().enumerate().take(6) {
        println!("  src[{}] name={:?} type={} tex={} {}x{} icons={} pixelChunk={} extra={}", i, s.name, s.r#type, s.texture_type, s.texture_width, s.texture_height, s.icons.len(), s.pixel_chunk, s.pixel_extra);
    }
    let names: Vec<&str> = f.timelines.iter().take(12).map(|t| t.label.as_str()).collect();
    println!("timelines sample: {:?}", names);
    for (mi, m) in f.motions.iter().enumerate().take(4) {
        println!("  motion[{}] nodes={} loopTime={} lastTime={} syncTime={} selfSync={} params={}", mi, m.nodes.len(), m.loop_time, m.last_time, m.sync_time, m.self_sync_time, m.parameter.len());
    }
    if let Some(ec) = f.eye_controls.first() {
        println!("eye: label={:?} begin={} end={} count={} int={}..{}", ec.label, ec.begin_frame, ec.end_frame, ec.blink_frame_count, ec.blink_interval_min, ec.blink_interval_max);
    }
    if std::env::var("KRKR_RS_EDUMP").is_ok() {
        for s in 0..f.sources.len() {
            for ii in 0..f.sources[s].icons.len() {
                let ic = &f.sources[s].icons[ii];
                println!("icon raw[{}/{}] {:?} compress={:?} pixel={}/{} pal={}/{} has_pal={} w={} h={}", s, ii, ic.name, ic.compress, ic.pixel_chunk, ic.pixel_extra, ic.pal_chunk, ic.pal_extra, ic.has_pal, ic.width, ic.height);
                if let Some(b) = f.psb().chunk_bytes(ic.pixel_chunk.max(0) as usize, ic.pixel_extra) {
                    println!("   pixel chunk len={} head={:02x?}", b.len(), &b[..b.len().min(16)]);
                }
                if ic.pal_chunk >= 0 {
                    if let Some(b) = f.psb().chunk_bytes(ic.pal_chunk as usize, ic.pal_extra) {
                        println!("   pal chunk len={} head={:02x?}", b.len(), &b[..b.len().min(16)]);
                    }
                }
                if let Some((w, h, rgba)) = f.icon_rgba(s, ii) {
                    let mut sum = [0u64; 4];
                    for p in rgba.chunks_exact(4) {
                        sum[0] += p[0] as u64;
                        sum[1] += p[1] as u64;
                        sum[2] += p[2] as u64;
                        sum[3] += p[3] as u64;
                    }
                    let n = (w as u64 * h as u64).max(1);
                    println!("icon[{}/{}] {}x{} avg={:.1},{:.1},{:.1},{:.1}", s, ii, w, h,
                        sum[0] as f64 / n as f64, sum[1] as f64 / n as f64,
                        sum[2] as f64 / n as f64, sum[3] as f64 / n as f64);
                } else {
                    println!("icon[{}/{}] decode fail", s, ii);
                }
            }
        }
        for (ni, n) in f.motions[0].nodes.iter().enumerate() {
            println!("node[{}] label={:?} type={} frames={} div={} removed={}", ni, n.label, n.r#type, n.frames.len(), n.mesh_division, n.removed);
            for fr in n.frames.iter().take(6) {
                println!("   f t={} ty={} content={} path={:?} bm={} has_color={} color={:x} opa={} has_opa={} coord=({},{}) zx={} zy={}",
                    fr.time, fr.r#type, fr.has_content, fr.path, fr.bm, fr.has_color, fr.color,
                    fr.opa_raw, fr.has_opa, fr.coord_x, fr.coord_y, fr.zx, fr.zy);
            }
        }
    }
    if args.len() >= 5 {
        let out = &args[2];
        let w: i32 = args[3].parse().unwrap();
        let h: i32 = args[4].parse().unwrap();
        let tick: f32 = args.get(7).and_then(|s| s.parse().ok()).unwrap_or(0.0);
        let motion_idx: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(0);
        let file = Rc::new(f);
        let mut engine = EmoteEngine::new();
        engine.main_file = Some(file.clone());
        engine.main_motion = Some((file.clone(), motion_idx));
        engine.adaptive_mesh_fallback = true;
        let mut vars = HashMap::new();
        for name in &file.variable_names { vars.insert(name.clone(), 0.0f64); }
        engine.set_pose_variables(&vars);
        let mut root = EmoteRenderMethod::default();
        root.r#type = 3;
        root.opa = 1.0;
        root.width = w as f32;
        root.height = h as f32;
        let z = (file.z_max * 2.0).max(30.0);
        root.attachMat = emote_ortho(0.0, w as f32, h as f32, 0.0, z, -z);
        let lim = EmoteLimit { origin_x: 0.0, origin_y: 0.0, width: w as f32, height: h as f32, z_max: z, view_w: 0.0, view_h: 0.0 };
        engine.progress(tick, std::slice::from_ref(&root), lim);
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut host = SoftEmoteHost::new(w, h, &mut rgba);
        let mut pool = EmoteMaskPool::default();
        engine.draw(&mut host, TARGET_MAIN, lim, &mut pool);
        for m in host.take_messages().iter().take(10) { println!("host: {}", m); }
        let nonblack = rgba.chunks_exact(4).filter(|p| p[0] | p[1] | p[2] != 0).count();
        let nontrans = rgba.chunks_exact(4).filter(|p| p[3] != 0).count();
        let mut sum = 0u64;
        for p in rgba.chunks_exact(4) { sum += p[0] as u64 + p[1] as u64 + p[2] as u64; }
        println!("render {}x{} has_pose={} nonblack={} nontrans={} avg_lum={:.2}", w, h, engine.has_pose_root(), nonblack, nontrans, sum as f64 / (w as f64 * h as f64 * 3.0));
        std::fs::write(out, &rgba).unwrap();
    }
    let _ = Matrix4::identity();
}
