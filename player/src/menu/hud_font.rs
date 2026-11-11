//! Antialiased Roboto at native pixel sizes; no runtime font parser or UI engine.

pub struct Font {
    size: usize,
    data: &'static [u8],
}

impl Font {
    pub fn for_height(height: u32) -> Self {
        let (size, data): (usize, &'static [u8]) = match height {
            0..900 => (18, include_bytes!("../../assets/hud/roboto-18.alpha")),
            900..1200 => (20, include_bytes!("../../assets/hud/roboto-20.alpha")),
            1200..1800 => (26, include_bytes!("../../assets/hud/roboto-26.alpha")),
            _ => (32, include_bytes!("../../assets/hud/roboto-32.alpha")),
        };
        Self { size, data }
    }

    pub fn line_height(&self) -> i32 {
        self.size as i32 + 7
    }

    pub fn width(&self, text: &str) -> i32 {
        text.chars().map(|ch| self.data[index(ch)] as i32).sum()
    }

    pub fn text(
        &self,
        pixels: &mut [u8],
        width: u32,
        origin: (i32, i32),
        text: &str,
        color: [u8; 4],
    ) {
        let (mut x, y) = origin;
        let cell_width = self.size + 4;
        let cell_height = self.size + 8;
        for ch in text.chars() {
            let index = index(ch);
            let start = 95 + index * cell_width * cell_height;
            for row in 0..cell_height {
                for col in 0..cell_width {
                    let coverage = u32::from(self.data[start + row * cell_width + col]);
                    let px = x + col as i32;
                    let py = y + row as i32;
                    if coverage == 0 || px < 0 || py < 0 || px >= width as i32 {
                        continue;
                    }
                    let offset = (py as usize * width as usize + px as usize) * 4;
                    let Some(pixel) = pixels.get_mut(offset..offset + 4) else {
                        continue;
                    };
                    let a = coverage * u32::from(color[3]) / 255;
                    if a == 0 {
                        continue;
                    }
                    let background = u32::from(pixel[3]) * (255 - a) / 255;
                    let alpha = a + background;
                    for channel in 0..3 {
                        pixel[channel] = ((u32::from(color[channel]) * a
                            + u32::from(pixel[channel]) * background)
                            / alpha) as u8;
                    }
                    pixel[3] = alpha as u8;
                }
            }
            x += self.data[index] as i32;
        }
    }
}

fn index(ch: char) -> usize {
    if ch.is_ascii() && (' '..='~').contains(&ch) {
        ch as usize - 32
    } else {
        b'?' as usize - 32
    }
}
