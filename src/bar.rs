//! Полоса загрузки: кнопка сжимается в тонкую линию, по которой скачет шарик.
//! GDI не умеет сглаживать, поэтому полоса рисуется по точкам в свой буфер.

/// Область полосы в координатах окна (при 96 точках на дюйм).
pub const LEFT: i32 = 24;
pub const TOP: i32 = 270;
pub const RIGHT: i32 = 456;
pub const BOTTOM: i32 = 330;

const START: f32 = 80.0; // линия начинается правее процентов
const END: f32 = 344.0; // и кончается левее кнопки «Отмена»
const LINE_Y: f32 = 308.0;
const THICK: f32 = 3.0;
const RADIUS: f32 = 5.0;

const AIR: f32 = 0.52; // секунд в прыжке
const TOUCH: f32 = 0.13; // секунд на линии
const HEIGHT: f32 = 18.0;
/// Скорость отрыва; с ней же шарик касается линии, поэтому движение без рывков.
const SPEED: f32 = 4.0 * HEIGHT / AIR;
const MORPH: f32 = 0.28; // секунд на превращение кнопки в линию

#[derive(Default)]
pub struct Bar {
    /// 0 — кнопка, 1 — линия
    open: f32,
    pub target: f32,
    shown: f32,
    speed: f32,
    time: f32,
    /// в Windows выключены анимации: шарик едет, но не скачет
    pub calm: bool,
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

impl Bar {
    /// Новая загрузка начинается с нуля без отката старой полосы.
    pub fn reset(&mut self) {
        (self.target, self.shown, self.speed, self.time) = (0.0, 0.0, 0.0, AIR * 0.5);
        self.open = self.open.max(0.001); // видна с первого же кадра
    }

    /// Сдвигает анимацию. `hurry` — всё скачано, осталось красиво доехать.
    pub fn step(&mut self, dt: f32, busy: bool, hurry: bool) {
        self.open = (self.open + (if busy { dt } else { -dt }) / MORPH).clamp(0.0, 1.0);
        if !busy {
            return;
        }
        self.time = (self.time + dt) % (AIR + TOUCH);
        // пружина без колебаний: догоняет цель и не проскакивает её
        let w = if hurry { 14.0 } else { 6.0 };
        let (x, e) = (self.shown - self.target, (-w * dt).exp());
        let c = (self.speed + w * x) * dt;
        self.speed = (self.speed - w * c) * e;
        self.shown = (self.target + (x + c) * e).clamp(0.0, 1.0);
    }

    pub fn arrived(&self) -> bool {
        self.open >= 1.0 && self.shown > 0.997
    }

    pub fn visible(&self) -> bool {
        self.open > 0.0
    }

    /// Доля превращения с плавным началом и концом.
    pub fn morph(&self) -> f32 {
        self.open * self.open * (3.0 - 2.0 * self.open)
    }

    pub fn percent(&self) -> i32 {
        (self.shown * 100.0 + 0.3) as i32
    }

    /// Высота шарика над линией, прогиб линии под ним и вытянутость шарика.
    fn hop(&self) -> (f32, f32, f32) {
        if self.calm {
            return (0.0, 0.0, 0.0);
        }
        if self.time < AIR {
            let u = self.time / AIR;
            // линия после толчка дрожит и затихает
            let string = -SPEED / 38.0 * (38.0 * self.time).sin() * (-9.0 * self.time).exp();
            (4.0 * HEIGHT * u * (1.0 - u), string, 0.08 * (1.0 - 2.0 * u).abs())
        } else {
            let press = ((self.time - AIR) / TOUCH * std::f32::consts::PI).sin();
            let deep = SPEED * TOUCH / std::f32::consts::PI * press;
            (-deep, deep, 0.08 - 0.26 * press)
        }
    }

    /// Рисует область LEFT..RIGHT на TOP..BOTTOM. Точки серые: 0x00RRGGBB.
    pub fn draw(&self, scale: f32) -> (i32, i32, Vec<u32>) {
        let (w, h) = (((RIGHT - LEFT) as f32 * scale).round() as i32, ((BOTTOM - TOP) as f32 * scale).round() as i32);
        let m = self.morph();
        let (left, right) = (mix(LEFT as f32, START, m), mix(RIGHT as f32, END, m));
        let (top, bottom) = (mix(276.0, LINE_Y - THICK / 2.0, m), mix(324.0, LINE_Y + THICK / 2.0, m));
        let rest = mix(255.0, 74.0, m); // незаполненная часть
        let ball = mix(START, END, self.shown);
        let filled = mix(left, right, self.shown);
        let (up, bend, stretch) = self.hop();
        let grown = ((m - 0.7) / 0.3).clamp(0.0, 1.0);
        let (rx, ry) = (RADIUS * (1.0 - stretch) * grown, RADIUS * (1.0 + stretch) * grown);
        let ball_y = LINE_Y - THICK / 2.0 - ry - up;
        let cover = |a: f32| (a * scale + 0.5).clamp(0.0, 1.0);
        let mut out = vec![0u32; (w * h) as usize];
        for px in 0..w {
            let x = LEFT as f32 + (px as f32 + 0.5) / scale;
            let near = (x - ball) / 17.0;
            let dy = bend * grown * (-near * near).exp();
            let across = cover(x - left).min(cover(right - x));
            let color = mix(rest, 255.0, cover(filled - x));
            let by_ball = grown > 0.0 && (x - ball).abs() < rx + 1.0;
            for py in 0..h {
                let y = TOP as f32 + (py as f32 + 0.5) / scale;
                let mut v = color * across * cover(y - top - dy).min(cover(bottom + dy - y));
                if by_ball && (y - ball_y).abs() < ry + 1.0 {
                    let far = (((x - ball) / rx).powi(2) + ((y - ball_y) / ry).powi(2)).sqrt();
                    v = mix(v, 255.0, cover((1.0 - far) * rx.min(ry)));
                }
                out[(py * w + px) as usize] = v as u32 * 0x010101;
            }
        }
        (w, h, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_only_forward() {
        for fps in [30.0, 60.0, 144.0] {
            let mut b = Bar::default();
            b.reset();
            let (mut before, mut biggest) = (0.0, 0.0f32);
            for i in 0..(fps * 4.0) as i32 {
                // цель прыгает редко и сильно, как при быстрой загрузке
                b.target = ((i as f32 / fps / 0.4).floor() * 0.13).min(1.0);
                b.step(1.0 / fps, true, b.target >= 1.0);
                assert!(b.shown >= before - 1e-6, "назад: {before} -> {}", b.shown);
                biggest = biggest.max((b.shown - before) * fps);
                before = b.shown;
            }
            assert!(b.arrived() && biggest < 1.5, "{biggest}");
        }
    }

    #[test]
    fn ball_never_jumps() {
        let mut b = Bar::default();
        b.reset();
        let mut last = None;
        for _ in 0..2000 {
            b.step(0.001, true, false);
            let (up, bend, stretch) = b.hop();
            if let Some((u, d, s)) = last {
                let (u, d, s): (f32, f32, f32) = (u, d, s);
                assert!((up - u).abs() < 0.2 && (bend - d).abs() < 0.2 && (stretch - s).abs() < 0.02);
            }
            last = Some((up, bend, stretch));
        }
    }
}
