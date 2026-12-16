//! Files a walker session reads and writes. A session document (`.hachi`) is a
//! save state with the desktop's metadata in a private `desk` chunk, which
//! other readers skip. Imported EEPROM images are read, never written.
use anyhow::{ensure, Context, Result};
use hs_core::{Images, Machine};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;
const METADATA: &[u8; 4] = b"desk";

pub(crate) fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(IMAGE_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= IMAGE_LIMIT as usize, "File is too large");
    Ok(bytes)
}

/// Replace `path` so that a crash leaves either the old file or the new one.
pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("File has no parent folder")?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

/// A save state with `metadata` added before its checksum.
pub(crate) fn with_metadata(state: &[u8], metadata: &[u8]) -> Vec<u8> {
    let body = state.len() - 40;
    let mut out = Vec::with_capacity(state.len() + metadata.len() + 8);
    out.extend_from_slice(&state[..body]);
    if !metadata.is_empty() {
        out.extend_from_slice(METADATA);
        out.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
        out.extend_from_slice(metadata);
    }
    let sum = hash(&out);
    out.extend_from_slice(b"SUM ");
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&sum);
    out
}

/// The desktop's metadata in a save state, empty when it has none.
pub fn metadata(state: &[u8]) -> Vec<u8> {
    let mut rest = state.get(12..).unwrap_or_default();
    while rest.len() >= 8 {
        let size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
        let Some(payload) = rest.get(8..8 + size) else {
            break;
        };
        if &rest[..4] == METADATA {
            return payload.to_vec();
        }
        rest = &rest[8 + size..];
    }
    Vec::new()
}

/// A walker from firmware and an EEPROM image. hachistep 0.7 and earlier kept
/// flash the firmware reprogrammed, the M95512 status bits and the sensor
/// calibration in a `.hachistep` file beside the image; those apply when
/// present.
pub(crate) fn import_eeprom(firmware: &[u8], path: &Path) -> Result<Machine> {
    let eeprom = read(path)?;
    ensure!(eeprom.len() == 65_536, "EEPROM must contain 65,536 bytes");
    let mut companion = path.as_os_str().to_owned();
    companion.push(".hachistep");
    let companion = PathBuf::from(companion);
    let mut images = Images::new(firmware, &eeprom)?;
    if companion.is_file() {
        let legacy = Companion::decode(&read(&companion)?)
            .with_context(|| format!("Could not read {}", companion.display()))?;
        if let Some(flash) = legacy.flash.filter(|_| legacy.origin == hash(firmware)) {
            images = Images::new(&flash, &eeprom)?;
        }
        images.eeprom_status = legacy.status;
        images.sensor_nonvolatile = legacy.sensor;
    }
    Ok(Machine::new(&images)?)
}

/// What 0.7 kept beside an EEPROM: an eight-byte magic, the SHA-256 of the
/// rest, then Borsh. `HSTEPnv2` holds the firmware's hash, the flash when it
/// differs, the status byte and the calibration; `HSTEPnv1` held the whole
/// flash and EEPROM.
struct Companion {
    origin: [u8; 32],
    flash: Option<Vec<u8>>,
    status: u8,
    sensor: [u8; 0x13],
}

impl Companion {
    fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() >= 40, "Unsupported file format");
        let (magic, body) = (&bytes[..8], &bytes[40..]);
        ensure!(bytes[8..40] == hash(body), "File checksum does not match");
        let mut r = Borsh(body);
        let origin = r.take(32)?.try_into().unwrap();
        let flash = match magic {
            b"HSTEPnv2" => r.option()?,
            b"HSTEPnv1" => {
                let flash = r.vec()?;
                r.vec()?;
                (hash(&flash) != origin).then_some(flash)
            }
            _ => anyhow::bail!("Unsupported file format"),
        };
        let status = r.take(1)?[0];
        let sensor = r.vec()?.try_into().ok().context("Invalid sensor image")?;
        Ok(Self {
            origin,
            flash,
            status,
            sensor,
        })
    }
}

struct Borsh<'a>(&'a [u8]);
impl<'a> Borsh<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(self.0.len() >= n, "File is truncated");
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }
    fn vec(&mut self) -> Result<Vec<u8>> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().unwrap());
        Ok(self.take(n as usize)?.to_vec())
    }
    fn option(&mut self) -> Result<Option<Vec<u8>>> {
        match self.take(1)?[0] {
            0 => Ok(None),
            1 => self.vec().map(Some),
            _ => anyhow::bail!("File is corrupt"),
        }
    }
}
