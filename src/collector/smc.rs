//! Temperatures, fan speed and power from the SMC, the chip that manages them.
//!
//! Apple does not document any of this, so whatever is missing is "unavailable".

use std::ffi::{CStr, c_char, c_void};

use core_foundation::dictionary::{CFDictionaryRef, CFMutableDictionaryRef};

use super::Sensors;

type Key = [u8; 4];

/// The kernel's `SMCParamStruct`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Message {
    key: u32,
    unused: [u32; 6],
    size: u32,
    kind: u32,
    attributes: [u8; 4],
    result: u8,
    status: u8,
    command: u8,
    pad: u8,
    index: u32,
    bytes: [u8; 32],
}

const _: () = assert!(size_of::<Message>() == 80);

// Every command here only reads.
const READ: u8 = 5;
const KEY_AT: u8 = 8;
const DESCRIBE: u8 = 9;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingService(port: u32, matching: CFDictionaryRef) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, connection: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> i32;
}

pub struct Smc {
    connection: Connection,
    cpu: Vec<Key>,
    gpu: Vec<Key>,
    fans: Vec<Key>,
}

impl Smc {
    pub fn open() -> Option<Self> {
        let connection = Connection::open(c"AppleSMC")?;
        let fans = connection
            .read(*b"FNum")
            .map_or(0, |(_, bytes)| bytes[0].min(9));
        let fans = (0..fans).map(|i| [b'F', b'0' + i, b'A', b'c']).collect();
        let (mut cpu, mut gpu) = (Vec::new(), Vec::new());
        // Sensor names differ between chips, so list them once rather than guess.
        for key in connection.keys() {
            match &key[..2] {
                b"Tp" | b"Te" => cpu.push(key),
                b"Tg" => gpu.push(key),
                _ => {}
            }
        }
        Some(Self {
            connection,
            cpu,
            gpu,
            fans,
        })
    }

    pub fn read(&self) -> Sensors {
        let fans = self
            .fans
            .iter()
            .filter_map(|&key| self.connection.float(key));
        Sensors {
            cpu_temperature: self.average(&self.cpu),
            gpu_temperature: self.average(&self.gpu),
            fan_rpm: fans.reduce(f32::max),
            watts: self.connection.float(*b"PSTR").filter(|w| *w > 0.0),
        }
    }

    fn average(&self, keys: &[Key]) -> Option<f32> {
        let readings = keys.iter().filter_map(|&key| self.connection.float(key));
        // A sleeping core reads as about zero.
        let real: Vec<f32> = readings.filter(|t| (10.0..130.0).contains(t)).collect();
        (!real.is_empty()).then(|| real.iter().sum::<f32>() / real.len() as f32)
    }
}

struct Connection(u32);

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe { IOServiceClose(self.0) };
    }
}

impl Connection {
    #[allow(deprecated)] // As in `mac.rs`, not worth the mach2 crate.
    fn open(class: &CStr) -> Option<Self> {
        unsafe {
            let matching = IOServiceMatching(class.as_ptr());
            if matching.is_null() {
                return None;
            }
            // This call consumes `matching`.
            let service = IOServiceGetMatchingService(0, matching.cast_const());
            if service == 0 {
                return None;
            }
            let mut connection = 0;
            let result = IOServiceOpen(service, libc::mach_task_self(), 0, &mut connection);
            IOObjectRelease(service);
            (result == 0).then_some(Self(connection))
        }
    }

    fn call(&self, input: Message) -> Option<Message> {
        const SELECTOR: u32 = 2;
        let mut output = Message::default();
        let mut size = size_of::<Message>();
        let result = unsafe {
            IOConnectCallStructMethod(
                self.0,
                SELECTOR,
                (&raw const input).cast(),
                size,
                (&raw mut output).cast(),
                &mut size,
            )
        };
        (result == 0 && output.result == 0).then_some(output)
    }

    /// A key's type and value.
    fn read(&self, key: Key) -> Option<(Key, [u8; 32])> {
        let key = u32::from_be_bytes(key);
        let about = self.call(Message {
            key,
            command: DESCRIBE,
            ..Default::default()
        })?;
        let value = self.call(Message {
            key,
            size: about.size,
            command: READ,
            ..Default::default()
        })?;
        Some((about.kind.to_be_bytes(), value.bytes))
    }

    fn float(&self, key: Key) -> Option<f32> {
        let (kind, bytes) = self.read(key)?;
        let value = f32::from_le_bytes(bytes[..4].try_into().unwrap());
        (kind == *b"flt " && value.is_finite()).then_some(value)
    }

    fn keys(&self) -> impl Iterator<Item = Key> {
        let count = self.read(*b"#KEY").map_or(0, |(_, bytes)| {
            u32::from_be_bytes(bytes[..4].try_into().unwrap()).min(10_000)
        });
        (0..count).filter_map(|index| {
            let found = self.call(Message {
                command: KEY_AT,
                index,
                ..Default::default()
            })?;
            Some(found.key.to_be_bytes())
        })
    }
}
