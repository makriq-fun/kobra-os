//! TMC2209 bit-bang UART frames, as encoded by Klipper `extras/tmc_uart.py`.
//!
//! The R528 DSP samples the shared TMC UART in software. Stepper interrupts
//! sometimes corrupt a register read. The bridge checks each read reply with
//! the same rules as Klipper to count and log corruption telemetry, while
//! forwarding the reply unmodified so Klipper retries immediately (~11 ms)
//! instead of hitting `RetryAsyncCommand`'s 0.5 s / 5 s timeout loop.

/// Sync byte Klipper sends in a register read request.
const REQUEST_SYNC: u8 = 0xf5;
/// Sync and master address the driver uses in a read reply.
const REPLY_SYNC: u8 = 0x05;
const REPLY_ADDR: u8 = 0xff;

/// CRC8-ATM, bits taken LSB first (`MCU_TMC_uart_bitbang._calc_crc8`).
fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        let mut b = byte;
        for _ in 0..8 {
            crc = if (crc >> 7) ^ (b & 1) != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
            b >>= 1;
        }
    }
    crc
}

/// Add a start and a stop bit around every byte (`_add_serial_bits`).
fn add_serial_bits(data: &[u8]) -> Vec<u8> {
    let mut bits = 0u128;
    for (i, &d) in data.iter().enumerate() {
        bits |= ((u128::from(d) << 1) | 0x200) << (i * 10);
    }
    (0..(data.len() * 10).div_ceil(8))
        .map(|i| (bits >> (i * 8)) as u8)
        .collect()
}

fn encode_reply(reg: u8, val: u32) -> Vec<u8> {
    let mut msg = vec![REPLY_SYNC, REPLY_ADDR, reg];
    msg.extend_from_slice(&val.to_be_bytes());
    msg.push(crc8(&msg));
    add_serial_bits(&msg)
}

/// Register number of a well-formed read request, or `None` for anything else.
pub fn read_request_register(write: &[u8]) -> Option<u8> {
    if write.len() != 5 {
        return None;
    }
    let bits = write
        .iter()
        .enumerate()
        .fold(0u64, |acc, (i, &b)| acc | (u64::from(b) << (i * 8)));
    let msg: Vec<u8> = (0..3).map(|i| (bits >> (i * 10 + 1)) as u8).collect();
    let mut expected = msg.clone();
    expected.push(crc8(&msg));
    let reg = msg[2];
    (msg[0] == REQUEST_SYNC && reg & 0x80 == 0 && add_serial_bits(&expected) == write)
        .then_some(reg)
}

/// Register value of a valid read reply (`_decode_read`), or `None` if corrupted.
pub fn decode_read_reply(reg: u8, data: &[u8]) -> Option<u32> {
    if data.len() != 10 {
        return None;
    }
    let bits = data
        .iter()
        .enumerate()
        .fold(0u128, |acc, (i, &b)| acc | (u128::from(b) << (i * 8)));
    let byte = |shift: usize| ((bits >> shift) & 0xff) as u32;
    let val = (byte(31) << 24) | (byte(41) << 16) | (byte(51) << 8) | byte(61);
    (encode_reply(reg, val) == data).then_some(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // Generated with Klipper v0.14.0 MCU_TMC_uart_bitbang:
    // (_encode_read(0xf5, addr, reg), _encode_write(0x05, 0xff, reg, val), write).
    const VECTORS: [(u8, u32, &str, &str, &str); 4] = [
        (0x6f, 0x8000_0000, "ea03e8ade1", "0afaef2dc000020820e8", "ea03e83dc000020820f2"),
        (0x02, 0x0000_001f, "ea1b48a092", "0afa4f20800002e823d5", "ea1b4830800002e82382"),
        (0x6f, 0xc017_0000, "ea0be8adba", "0afaef2de02e0208a0b1", "ea0be83de02e0208a0dd"),
        (0x00, 0x0000_01c0, "ea130820aa", "0afa0f2080000a08b89d", "ea13083080000a08b8bc"),
    ];

    #[test]
    fn matches_klipper_encoding() {
        for (reg, val, request, reply, write) in VECTORS {
            assert_eq!(read_request_register(&hex(request)), Some(reg));
            assert_eq!(read_request_register(&hex(write)), None);
            assert_eq!(decode_read_reply(reg, &hex(reply)), Some(val));
            assert_eq!(encode_reply(reg, val), hex(reply));
        }
    }

    #[test]
    fn rejects_corrupted_replies() {
        let (reg, _, _, reply, _) = VECTORS[0];
        let good = hex(reply);
        for byte in 0..good.len() {
            for bit in 0..8 {
                let mut bad = good.clone();
                bad[byte] ^= 1 << bit;
                assert_eq!(decode_read_reply(reg, &bad), None, "byte {byte} bit {bit}");
            }
        }
        assert_eq!(decode_read_reply(reg, &[]), None);
        assert_eq!(decode_read_reply(reg, &good[..9]), None);
        assert_eq!(decode_read_reply(0x02, &good), None);
    }

    #[test]
    fn ignores_malformed_requests() {
        let mut bad = hex(VECTORS[0].2);
        bad[4] ^= 0x02;
        assert_eq!(read_request_register(&bad), None);
        assert_eq!(read_request_register(&[]), None);
    }
}
