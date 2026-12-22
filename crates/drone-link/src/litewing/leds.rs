//! The four RGB LEDs on the LiteWing's positioning module, over CRTP port 9 with the commands of CircuitDigest's
//! firmware. Their state is sent whole and repeated, so a lost packet or a restarted drone puts itself right.

use super::crtp::{Packet, Port};

pub const LED_COUNT: usize = 4;

const SET: u8 = 0;
const SHOW: u8 = 1;
const BLINK: u8 = 3;

/// Red, green and blue.
pub type Colour = [u8; 3];

/// On and off times in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blink {
    pub on: u16,
    pub off: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leds {
    pub colours: [Colour; LED_COUNT],
    pub blink: Option<Blink>,
}

impl Leds {
    pub const OFF: Self = Self {
        colours: [[0; 3]; LED_COUNT],
        blink: None,
    };

    pub fn all(colour: Colour) -> Self {
        Self {
            colours: [colour; LED_COUNT],
            blink: None,
        }
    }

    pub fn blinking(self, on: u16, off: u16) -> Self {
        Self {
            blink: Some(Blink { on, off }),
            ..self
        }
    }

    /// As bright as `share` of full, from 0 to 1.
    pub fn dimmed(self, share: f32) -> Self {
        let share = if share.is_finite() {
            share.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            colours: self
                .colours
                .map(|colour| colour.map(|part| (f32::from(part) * share).round() as u8)),
            ..self
        }
    }

    pub(super) fn packets(&self) -> Vec<Packet> {
        let mut packets: Vec<Packet> = self
            .colours
            .iter()
            .zip(0u8..)
            .map(|([red, green, blue], index)| {
                Packet::new(Port::Leds, SET, vec![index, *red, *green, *blue])
            })
            .collect();
        packets.push(Packet::new(Port::Leds, SHOW, Vec::new()));
        let mut blink = vec![u8::from(self.blink.is_some())];
        let Blink { on, off } = self.blink.unwrap_or(Blink { on: 0, off: 0 });
        blink.extend_from_slice(&on.to_be_bytes());
        blink.extend_from_slice(&off.to_be_bytes());
        packets.push(Packet::new(Port::Leds, BLINK, blink));
        packets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sends_each_led_then_shows_them_then_the_blink() {
        let mut leds = Leds::all([10, 20, 30]).blinking(500, 300);
        leds.colours[2] = [1, 2, 3];
        let packets = leds.packets();
        assert!(packets.iter().all(|packet| packet.port == 9));
        let sent: Vec<(u8, &[u8])> = packets
            .iter()
            .map(|packet| (packet.channel, packet.data.as_slice()))
            .collect();
        // The blink bytes are what CircuitDigest's np_start_blink sends for 500 and 300 ms.
        assert_eq!(
            sent,
            [
                (0, &[0, 10, 20, 30][..]),
                (0, &[1, 10, 20, 30]),
                (0, &[2, 1, 2, 3]),
                (0, &[3, 10, 20, 30]),
                (1, &[]),
                (3, &[1, 0x01, 0xf4, 0x01, 0x2c]),
            ]
        );
        assert_eq!(
            Leds::OFF.packets().last().unwrap().data,
            [0, 0, 0, 0, 0],
            "as np_stop_blink"
        );
    }

    #[test]
    fn dims_every_part_and_never_past_full() {
        assert_eq!(Leds::all([255, 100, 0]).dimmed(0.3).colours[0], [77, 30, 0]);
        assert_eq!(Leds::all([255; 3]).dimmed(9.0).colours[0], [255; 3]);
        assert_eq!(Leds::all([255; 3]).dimmed(f32::NAN).colours[0], [0; 3]);
    }
}
