//! `rotatezoom` / `rotatevanish` / `rotateswap` transition handlers,
//! ported from `plugins/extrans/rotatebase.cpp` and `plugins/extrans/rotatetrans.cpp`.

use krkr_core::main::plugin::{
    option_number, option_real, TransitionFrame, TransitionHandler, TransitionProvider,
    TransitionRequest, TransitionSetup,
};
use tjs2::{TjsThrow, Vm};

use crate::transition_util::{out_row_mut, px_row, row_get, row_put, START_FAILED};

const ROT_PI: f64 = 3.14159265368979;

#[derive(Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct RotateDrawLine {
    start: i64,
    sx: i64,
    sy: i64,
    stepx: i64,
    stepy: i64,
}

impl Default for RotateDrawLine {
    fn default() -> Self {
        RotateDrawLine {
            start: 0,
            sx: 0,
            sy: 0,
            stepx: 0,
            stepy: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct RotateRegion {
    left: i64,
    right: i64,
    ty: i32,
}

struct RotateDrawData {
    regions: Vec<RotateRegion>,
    src1: RotateDrawLine,
    src2: RotateDrawLine,
}

impl RotateDrawData {
    fn new(width: i64) -> Self {
        RotateDrawData {
            regions: vec![RotateRegion {
                left: 0,
                right: width,
                ty: 0,
            }],
            src1: RotateDrawLine::default(),
            src2: RotateDrawLine::default(),
        }
    }

    fn reset(&mut self, width: i64) {
        self.regions.clear();
        self.regions.push(RotateRegion {
            left: 0,
            right: width,
            ty: 0,
        });
    }
}

#[derive(Clone, Copy)]
enum RotateKind {
    Zoom {
        factor: f64,
        target_factor: f64,
        accel: f64,
        twist: f64,
        twist_accel: f64,
        center_x: i32,
        center_y: i32,
        fix_src1: bool,
    },
    Swap {
        twist: f32,
    },
}

pub struct RotateHandler {
    time_ms: i64,
    width: i32,
    height: i32,
    bg_color: u32,
    draw_data: Vec<RotateDrawData>,
    kind: RotateKind,
}

#[inline]
fn clip_i64(l: &mut i64, r: &mut i64, cl: i64, cr: i64) -> bool {
    if *l < cl {
        *l = cl;
    }
    if *r > cr {
        *r = cr;
    }
    *l < *r
}

#[inline]
fn swap_i64(a: &mut i64, b: &mut i64) {
    std::mem::swap(a, b);
}

impl RotateHandler {
    fn new(time_ms: i64, width: i32, height: i32, bg_color: u32, kind: RotateKind) -> Self {
        let draw_data = (0..height.max(0))
            .map(|_| RotateDrawData::new(width as i64))
            .collect();
        RotateHandler {
            time_ms,
            width,
            height,
            bg_color,
            draw_data,
            kind,
        }
    }

    fn add_line(&mut self, line: usize, mut left: i64, mut right: i64, ty: i32) {
        if line >= self.draw_data.len() {
            return;
        }
        let width = self.width as i64;
        if !clip_i64(&mut left, &mut right, 0, width) {
            return;
        }
        let data = &mut self.draw_data[line];
        for i in 0..data.regions.len() {
            if data.regions[i].left == data.regions[i].right {
                continue;
            }
            if data.regions[i].left >= left && data.regions[i].right <= right {
                data.regions[i].right = data.regions[i].left;
                continue;
            }
            if data.regions[i].left < left && data.regions[i].right > right {
                let right_part = RotateRegion {
                    left: right,
                    right: data.regions[i].right,
                    ty: data.regions[i].ty,
                };
                data.regions.push(right_part);
                data.regions[i].right = left;
                break;
            }
            if data.regions[i].left < left && data.regions[i].right > left {
                data.regions[i].right = left;
                continue;
            }
            if data.regions[i].left < right && data.regions[i].right > right {
                data.regions[i].left = right;
                continue;
            }
        }
        let mut slot = None;
        for (i, r) in data.regions.iter().enumerate() {
            if r.left == r.right {
                slot = Some(i);
                break;
            }
        }
        let idx = match slot {
            Some(i) => i,
            None => {
                data.regions.push(RotateRegion {
                    left: 0,
                    right: 0,
                    ty: 0,
                });
                data.regions.len() - 1
            }
        };
        data.regions[idx] = RotateRegion { left, right, ty };
    }

    fn add_source(&mut self, points: &[Point; 3], ty: i32) {
        let width = self.width as i64;
        let height = self.height as i64;
        let mut points_x = [0i64; 4];
        let mut points_y = [0i64; 4];

        points_x[0] = points[0].x as i64;
        points_y[0] = points[0].y as i64;
        let mut leftlimit = points_x[0];
        let mut rightlimit = points_x[0];
        let mut scanlinestart = points_y[0];
        let mut toppoint = 0usize;
        let mut scanlineend = points_y[0];
        let mut bottompoint = 0usize;

        points_x[1] = points[1].x as i64;
        points_y[1] = points[1].y as i64;
        if leftlimit > points_x[1] {
            leftlimit = points_x[1];
        }
        if rightlimit < points_x[1] {
            rightlimit = points_x[1];
        }
        if scanlinestart > points_y[1] {
            scanlinestart = points_y[1];
            toppoint = 1;
        }
        if scanlineend < points_y[1] {
            scanlineend = points_y[1];
            bottompoint = 1;
        }

        points_x[2] = points[1].x as i64 - points[0].x as i64 + points[2].x as i64;
        points_y[2] = points[1].y as i64 - points[0].y as i64 + points[2].y as i64;
        if leftlimit > points_x[2] {
            leftlimit = points_x[2];
        }
        if rightlimit < points_x[2] {
            rightlimit = points_x[2];
        }
        if scanlinestart > points_y[2] {
            scanlinestart = points_y[2];
            toppoint = 2;
        }
        if scanlineend < points_y[2] {
            scanlineend = points_y[2];
            bottompoint = 2;
        }

        points_x[3] = points[2].x as i64;
        points_y[3] = points[2].y as i64;
        if leftlimit > points_x[3] {
            leftlimit = points_x[3];
        }
        if rightlimit < points_x[3] {
            rightlimit = points_x[3];
        }
        if scanlinestart > points_y[3] {
            scanlinestart = points_y[3];
            toppoint = 3;
        }
        if scanlineend < points_y[3] {
            scanlineend = points_y[3];
            bottompoint = 3;
        }

        if leftlimit >= width || rightlimit < 0 || scanlinestart >= height || scanlineend < 0 {
            return;
        }

        let mut y = 0i64.max(scanlinestart);
        let ylim = (height - 1).min(scanlineend);

        let mut pd = toppoint;
        let mut pdnext = toppoint;
        pdnext = (pdnext + 3) & 3;
        while pdnext != bottompoint && points_y[pdnext] < y {
            pdnext = (pdnext + 3) & 3;
            pd = (pd + 3) & 3;
        }
        while pdnext != bottompoint && points_y[pdnext] == y {
            pd = (pd + 3) & 3;
            pdnext = (pdnext + 3) & 3;
        }

        let mut pa = toppoint;
        let mut panext = toppoint;
        panext = (panext + 1) & 3;
        while panext != bottompoint && points_y[panext] < y {
            panext = (panext + 1) & 3;
            pa = (pa + 1) & 3;
        }
        while panext != bottompoint && points_y[panext] == y {
            pa = (pa + 1) & 3;
            panext = (panext + 1) & 3;
        }

        let mut pdstepx = if points_y[pdnext] - points_y[pd] + 1 != 0 {
            65536 * (points_x[pdnext] - points_x[pd]) / (points_y[pdnext] - points_y[pd] + 1)
        } else {
            65536
        };
        let mut pastepx = if points_y[panext] - points_y[pa] + 1 != 0 {
            65536 * (points_x[panext] - points_x[pa]) / (points_y[panext] - points_y[pa] + 1)
        } else {
            65536
        };

        let mut sdstep = if points_y[pdnext] - points_y[pd] + 1 != 0 {
            let d = points_y[pdnext] - points_y[pd] + 1;
            match pd {
                0 => 65536 * height / d,
                1 => 65536 * (-width) / d,
                2 => 65536 * (-height) / d,
                3 => 65536 * width / d,
                _ => 65536,
            }
        } else {
            65536
        };
        let mut sastep = if points_y[panext] - points_y[pa] + 1 != 0 {
            let d = points_y[panext] - points_y[pa] + 1;
            match pa {
                0 => 65536 * width / d,
                1 => 65536 * height / d,
                2 => 65536 * (-width) / d,
                3 => 65536 * (-height) / d,
                _ => 65536,
            }
        } else {
            65536
        };

        let mut pdx = points_x[pd] * 65536;
        if points_y[pd] < y {
            pdx += pdstepx * (y - points_y[pd]);
        }
        let mut pax = points_x[pa] * 65536;
        if points_y[pa] < y {
            pax += pastepx * (y - points_y[pa]);
        }

        let mut sd = match pd {
            0 => 0,
            1 => width * 65536 - 1,
            2 => height * 65536 - 1,
            3 => 0,
            _ => 0,
        };
        if points_y[pd] < y {
            sd += sdstep * (y - points_y[pd]);
        }
        let mut sa = match pa {
            0 => 0,
            1 => 0,
            2 => width * 65536 - 1,
            3 => height * 65536 - 1,
            _ => 0,
        };
        if points_y[pa] < y {
            sa += sastep * (y - points_y[pa]);
        }

        while y <= ylim {
            let mut ddx = pdx >> 16;
            let mut adx = pax >> 16;

            let (mut dx, mut dy) = match pd {
                0 => (0, sd),
                1 => (sd, 0),
                2 => (width * 65536 - 1, sd),
                3 => (sd, height * 65536 - 1),
                _ => (0, 0),
            };
            let (mut ax, mut ay) = match pa {
                0 => (sa, 0),
                1 => (width * 65536 - 1, sa),
                2 => (sa, height * 65536 - 1),
                3 => (0, sa),
                _ => (0, 0),
            };

            if adx < ddx {
                swap_i64(&mut dx, &mut ax);
                swap_i64(&mut dy, &mut ay);
                swap_i64(&mut adx, &mut ddx);
            }

            let (sxstep, systep) = if adx != ddx {
                let d = adx - ddx + 1;
                ((ax - dx + 1) / d, (ay - dy + 1) / d)
            } else {
                (65536, 65536)
            };

            self.add_line(y as usize, ddx, adx + 1, ty);
            if y >= 0 && (y as usize) < self.draw_data.len() {
                let drawline = if ty == 1 {
                    &mut self.draw_data[y as usize].src1
                } else {
                    &mut self.draw_data[y as usize].src2
                };
                drawline.start = ddx;
                drawline.sx = dx;
                drawline.sy = dy;
                drawline.stepx = sxstep;
                drawline.stepy = systep;
            }

            if points_y[pdnext] == y {
                loop {
                    pd = (pd + 3) & 3;
                    pdnext = (pdnext + 3) & 3;
                    if !(pdnext != bottompoint && points_y[pdnext] == y) {
                        break;
                    }
                }
                let d = points_y[pdnext] - points_y[pd] + 1;
                pdstepx = if d != 0 {
                    65536 * (points_x[pdnext] - points_x[pd]) / d
                } else {
                    65536
                };
                sdstep = if d != 0 {
                    match pd {
                        0 => 65536 * height / d,
                        1 => 65536 * (-width) / d,
                        2 => 65536 * (-height) / d,
                        3 => 65536 * width / d,
                        _ => 65536,
                    }
                } else {
                    65536
                };
                sd = match pd {
                    0 => 0,
                    1 => width * 65536 - 1,
                    2 => height * 65536 - 1,
                    3 => 0,
                    _ => 0,
                };
                pdx = points_x[pd] * 65536;
            }

            if points_y[panext] == y {
                loop {
                    pa = (pa + 1) & 3;
                    panext = (panext + 1) & 3;
                    if !(panext != bottompoint && points_y[panext] == y) {
                        break;
                    }
                }
                let d = points_y[panext] - points_y[pa] + 1;
                pastepx = if d != 0 {
                    65536 * (points_x[panext] - points_x[pa]) / d
                } else {
                    65536
                };
                sastep = if d != 0 {
                    match pa {
                        0 => 65536 * width / d,
                        1 => 65536 * height / d,
                        2 => 65536 * (-width) / d,
                        3 => 65536 * (-height) / d,
                        _ => 65536,
                    }
                } else {
                    65536
                };
                sa = match pa {
                    0 => 0,
                    1 => 0,
                    2 => width * 65536 - 1,
                    3 => height * 65536 - 1,
                    _ => 0,
                };
                pax = points_x[pa] * 65536;
            }

            pdx += pdstepx;
            pax += pastepx;
            sd += sdstep;
            sa += sastep;
            y += 1;
        }
    }

    fn calc_position(&mut self, cur_time: i64, total_time: i64) {
        let width = self.width;
        let height = self.height;
        let kind = self.kind;
        match kind {
            RotateKind::Zoom {
                factor,
                target_factor,
                accel,
                twist,
                twist_accel,
                center_x,
                center_y,
                fix_src1,
            } => {

                let mut points = [
                    Point { x: 0, y: 0 },
                    Point { x: width - 1, y: 0 },
                    Point { x: 0, y: height - 1 },
                ];
                self.add_source(&points, if fix_src1 { 1 } else { 2 });

                let ct = cur_time.min(i32::MAX as i64) as i32;
                let tt = total_time.min(i32::MAX as i64) as i32;
                let mut zm = ct as f32 / tt as f32;
                let mut tm = zm;
                if accel < 0.0 {
                    zm = 1.0 - zm;
                    zm = (zm as f64).powf(-accel) as f32;
                    zm = 1.0 - zm;
                } else if accel > 0.0 {
                    zm = (zm as f64).powf(accel) as f32;
                }

                let scx = width / 2;
                let scy = height / 2;
                let cx = ((scx - center_x) as f32 * zm + center_x as f32) as i32;
                let cy = ((scy - center_y) as f32 * zm + center_y as f32) as i32;

                if twist_accel < 0.0 {
                    tm = 1.0 - tm;
                    tm = (tm as f64).powf(-twist_accel) as f32;
                    tm = 1.0 - tm;
                } else if twist_accel > 0.0 {
                    tm = (tm as f64).powf(twist_accel) as f32;
                }

                let rad: f32 = if cur_time == total_time {
                    0.0
                } else {
                    (2.0 * ROT_PI * twist * tm as f64) as f32
                };
                zm = ((target_factor - factor) * zm as f64 + factor) as f32;
                let s = rad.sin() * zm;
                let c = rad.cos() * zm;

                points[0].x =
                    ((-(cx as f32)) * c + (-(cy as f32)) * s + scx as f32) as i32;
                points[0].y =
                    ((-(cx as f32)) * (-s) + (-(cy as f32)) * c + scy as f32) as i32;
                points[1].x = (((width - 1 - cx) as f32) * c
                    + (-(cy as f32)) * s
                    + scx as f32) as i32;
                points[1].y = (((width - 1 - cx) as f32) * (-s)
                    + (-(cy as f32)) * c
                    + scy as f32) as i32;
                points[2].x = ((-(cx as f32)) * c
                    + ((height - 1 - cy) as f32) * s
                    + scx as f32) as i32;
                points[2].y = ((-(cx as f32)) * (-s)
                    + ((height - 1 - cy) as f32) * c
                    + scy as f32) as i32;

                self.add_source(&points, if fix_src1 { 2 } else { 1 });
            }
            RotateKind::Swap { twist } => {
                let scx = width / 2;
                let scy = height / 2;
                let ct = cur_time.min(i32::MAX as i64) as i32;
                let tt = total_time.min(i32::MAX as i64) as i32;
                let zm = ct as f32 / tt as f32;

                let do_case0 = |h: &mut Self| {
                    let tm0 = zm * zm;
                    let cx_base = ((-(scx as f32)) * tm0 + scx as f32) as f64;
                    let cx =
                        (cx_base + (tm0 as f64 * ROT_PI).sin() * scx as f64 * 1.5) as i32;
                    let cy = ((-(scy as f32)) * tm0 + scy as f32) as i32;
                    let rad: f32 = tm0 * twist;
                    let tm = 1.0 - tm0;
                    let s = rad.sin() * tm;
                    let c = rad.cos() * tm;
                    let mut points = [Point { x: 0, y: 0 }; 3];
                    points[0].x =
                        ((-(scx as f32)) * c + (-(scy as f32)) * s + cx as f32) as i32;
                    points[0].y = (((-(scx as f32)) * (-s) + (-(scy as f32)) * c) * tm
                        + cy as f32) as i32;
                    points[1].x = (((width - 1 - scx) as f32) * c
                        + (-(scy as f32)) * s
                        + cx as f32) as i32;
                    points[1].y = ((((width - 1 - scx) as f32) * (-s)
                        + (-(scy as f32)) * c)
                        * tm
                        + cy as f32) as i32;
                    points[2].x = ((-(scx as f32)) * c
                        + ((height - 1 - scy) as f32) * s
                        + cx as f32) as i32;
                    points[2].y = (((-(scx as f32)) * (-s)
                        + ((height - 1 - scy) as f32) * c)
                        * tm
                        + cy as f32) as i32;
                    h.add_source(&points, 1);
                };
                let do_case1 = |h: &mut Self| {
                    let tm0 = 1.0 - (1.0 - zm) * (1.0 - zm);
                    let cx_base =
                        (((scx - (width - 1)) as f32) * tm0 + (width - 1) as f32) as f64;
                    let cx =
                        (cx_base - (tm0 as f64 * ROT_PI).sin() * scx as f64 * 1.5) as i32;
                    let cy = (((scy - (height - 1)) as f32) * tm0 + (height - 1) as f32) as i32;
                    let rad: f32 = (-1.0 + tm0) * twist;
                    let s = rad.sin() * tm0;
                    let c = rad.cos() * tm0;
                    let tm = tm0;
                    let mut points = [Point { x: 0, y: 0 }; 3];
                    points[0].x =
                        ((-(scx as f32)) * c + (-(scy as f32)) * s + cx as f32) as i32;
                    points[0].y = (((-(scx as f32)) * (-s) + (-(scy as f32)) * c) * tm
                        + cy as f32) as i32;
                    points[1].x = (((width - 1 - scx) as f32) * c
                        + (-(scy as f32)) * s
                        + cx as f32) as i32;
                    points[1].y = ((((width - 1 - scx) as f32) * (-s)
                        + (-(scy as f32)) * c)
                        * tm
                        + cy as f32) as i32;
                    points[2].x = ((-(scx as f32)) * c
                        + ((height - 1 - scy) as f32) * s
                        + cx as f32) as i32;
                    points[2].y = (((-(scx as f32)) * (-s)
                        + ((height - 1 - scy) as f32) * c)
                        * tm
                        + cy as f32) as i32;
                    h.add_source(&points, 2);
                };

                if cur_time >= total_time / 2 {
                    do_case0(self);
                    do_case1(self);
                } else {
                    do_case1(self);
                    do_case0(self);
                }
            }
        }
    }

    fn process_rows(&mut self, f: &mut TransitionFrame<'_>) {
        let width = self.width;
        let height = self.height;
        if width <= 0 || height <= 0 {
            return;
        }
        let wu = width as usize;
        let hu = height as usize;
        let src1 = f.src1;
        let src2 = f.src2;
        let (s1w, s1h) = (f.src1_w, f.src1_h);
        let (s2w, s2h) = (f.src2_w, f.src2_h);
        let out = &mut f.out;

        for y in 0..height {
            let line = &self.draw_data[y as usize];
            let Some(out_row) = out_row_mut(out, wu, hu, y as i64) else {
                continue;
            };
            for region in line.regions.iter() {
                if region.left == region.right {
                    continue;
                }
                let mut l = region.left;
                let mut r = region.right;
                if !clip_i64(&mut l, &mut r, 0, width as i64) {
                    continue;
                }
                if region.ty == 0 {
                    for x in l..r {
                        row_put(out_row, x as usize, self.bg_color);
                    }
                } else {
                    let (drawline, src, sw, sh) = if region.ty == 1 {
                        (&line.src1, src1, s1w, s1h)
                    } else {
                        (&line.src2, src2, s2w, s2h)
                    };
                    let delta = l - drawline.start;
                    if drawline.stepx == 65536 && drawline.stepy == 0 {
                        let sy = drawline.sy >> 16;
                        let sx = (drawline.sx + delta * drawline.stepx) >> 16;
                        let src_row = px_row(src, sw, sh, sy);
                        for x in l..r {
                            let v = row_get(src_row, sx + (x - l));
                            row_put(out_row, x as usize, v);
                        }
                    } else if drawline.stepy == 0 {
                        let sy = drawline.sy >> 16;
                        let src_row = px_row(src, sw, sh, sy);
                        let mut curx = drawline.sx + delta * drawline.stepx;
                        for x in l..r {
                            let v = row_get(src_row, curx >> 16);
                            row_put(out_row, x as usize, v);
                            curx += drawline.stepx;
                        }
                    } else {
                        let mut curx = drawline.sx + delta * drawline.stepx;
                        let mut cury = drawline.sy + delta * drawline.stepy;
                        for x in l..r {
                            let src_row = px_row(src, sw, sh, cury >> 16);
                            let v = row_get(src_row, curx >> 16);
                            row_put(out_row, x as usize, v);
                            curx += drawline.stepx;
                            cury += drawline.stepy;
                        }
                    }
                }
            }
        }
    }
}

impl TransitionHandler for RotateHandler {
    fn process(&mut self, f: &mut TransitionFrame<'_>) {
        let time = self.time_ms.max(2);
        let cur_time = f.elapsed_ms.max(0).min(time);
        let width = self.width as i64;
        for row in self.draw_data.iter_mut() {
            row.reset(width);
        }
        self.calc_position(cur_time, time);
        self.process_rows(f);
    }
}

pub struct RotateZoomProvider;

impl TransitionProvider for RotateZoomProvider {
    fn name(&self) -> &'static str {
        "rotatezoom"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        if req.width != req.src_width || req.height != req.src_height {
            return Err(TjsThrow::error(START_FAILED));
        }
        let mut time = option_number(vm, req.options, "time")
            .ok_or_else(|| TjsThrow::error(START_FAILED))?;
        if time < 2 {
            time = 2;
        }
        let factor = option_real(vm, req.options, "factor").unwrap_or(1.0);
        let accel = option_real(vm, req.options, "accel").unwrap_or(0.0);
        let twist = option_real(vm, req.options, "twist").unwrap_or(2.0);
        let twist_accel = option_real(vm, req.options, "twistaccel").unwrap_or(-2.0);
        let center_x = option_number(vm, req.options, "centerx").unwrap_or(req.width / 2) as i32;
        let center_y = option_number(vm, req.options, "centery").unwrap_or(req.height / 2) as i32;
        Ok(TransitionSetup {
            handler: Box::new(RotateHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                0,
                RotateKind::Zoom {
                    factor,
                    target_factor: 1.0,
                    accel,
                    twist,
                    twist_accel,
                    center_x,
                    center_y,
                    fix_src1: true,
                },
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}

pub struct RotateVanishProvider;

impl TransitionProvider for RotateVanishProvider {
    fn name(&self) -> &'static str {
        "rotatevanish"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        if req.width != req.src_width || req.height != req.src_height {
            return Err(TjsThrow::error(START_FAILED));
        }
        let mut time = option_number(vm, req.options, "time")
            .ok_or_else(|| TjsThrow::error(START_FAILED))?;
        if time < 2 {
            time = 2;
        }
        let accel = option_real(vm, req.options, "accel").unwrap_or(2.0);
        let twist = option_real(vm, req.options, "twist").unwrap_or(2.0);
        let twist_accel = option_real(vm, req.options, "twistaccel").unwrap_or(2.0);
        let center_x = option_number(vm, req.options, "centerx").unwrap_or(req.width / 2) as i32;
        let center_y = option_number(vm, req.options, "centery").unwrap_or(req.height / 2) as i32;
        Ok(TransitionSetup {
            handler: Box::new(RotateHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                0,
                RotateKind::Zoom {
                    factor: 1.0,
                    target_factor: 0.0,
                    accel,
                    twist,
                    twist_accel,
                    center_x,
                    center_y,
                    fix_src1: false,
                },
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}

pub struct RotateSwapProvider;

impl TransitionProvider for RotateSwapProvider {
    fn name(&self) -> &'static str {
        "rotateswap"
    }

    fn start_transition(
        &self,
        vm: &mut Vm,
        req: &TransitionRequest<'_>,
    ) -> Result<TransitionSetup, TjsThrow> {
        if req.width != req.src_width || req.height != req.src_height {
            return Err(TjsThrow::error(START_FAILED));
        }
        let mut time = option_number(vm, req.options, "time")
            .ok_or_else(|| TjsThrow::error(START_FAILED))?;
        if time < 2 {
            time = 2;
        }
        let bg_color = option_number(vm, req.options, "bgcolor").unwrap_or(0) as i32 as u32;
        let twist = option_real(vm, req.options, "twist").unwrap_or(1.0);
        let twist_f = (twist * ROT_PI * 2.0) as f32;
        Ok(TransitionSetup {
            handler: Box::new(RotateHandler::new(
                time,
                req.width as i32,
                req.height as i32,
                bg_color,
                RotateKind::Swap { twist: twist_f },
            )),
            phase_max: 255,
            time_ms: time,
            exchange: true,
        })
    }
}
