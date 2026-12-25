//! Files a walker session reads and writes. A session document (`.hachi`) is a
//! save state with the desktop's metadata in a private `desk` chunk, which
//! other readers skip. Imported EEPROM images are read, never written.
use anyhow::{ensure, Context, Result};
use hs_core::{Duration, Images, Machine, StateFile};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;
/// The desktop's chunk in a session document.
pub(crate) const METADATA: &[u8; 4] = b"desk";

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

/// `state` with `chunks` in place of any it holds with those tags; an empty
/// payload removes its tag.
pub(crate) fn compose(state: &[u8], chunks: &[([u8; 4], &[u8])]) -> Result<Vec<u8>> {
    Ok(StateFile::parse(state)?.with(chunks))
}

/// A chunk of a save state, empty when it has none.
pub(crate) fn chunk(state: &[u8], tag: &[u8; 4]) -> Vec<u8> {
    StateFile::parse(state)
        .ok()
        .and_then(|file| file.get(tag).map(<[u8]>::to_vec))
        .unwrap_or_default()
}

/// What the walker keeps without power. While the EEPROM writes a page, its
/// cells hold neither the old bytes nor the new, so this lets a copy finish.
pub(crate) fn images(machine: &Machine) -> Result<Images> {
    if !machine.eeprom_busy() {
        return Ok(machine.images());
    }
    let mut machine = machine.clone();
    // Shorter than it takes the firmware to start another page.
    let step = Duration::from_micros(10);
    // A write takes 5 ms.
    for _ in 0..1000 {
        let end = machine.now().checked_add(step).context("Clock overflow")?;
        machine.run_until(end, &[], &mut ())?;
        if !machine.eeprom_busy() {
            return Ok(machine.images());
        }
    }
    anyhow::bail!("The EEPROM is still writing")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guest::Guest;
    use hs_core::Time;

    #[test]
    fn a_page_being_written_is_kept_whole() {
        let mut guest = Guest::new();
        guest.write_eeprom(0x0100, b"walker");
        guest.write_eeprom(0x0180, b"second");
        let mut machine =
            Machine::new(&Images::new(&guest.finish(0), &[0xFF; 65_536]).unwrap()).unwrap();
        let (mut torn, mut now) = (0, Time::from_micros(0));
        while machine.images().eeprom[0x180..0x186] != *b"second" || machine.eeprom_busy() {
            now = now.checked_add(Duration::from_micros(100)).unwrap();
            assert!(now < Time::from_micros(1_000_000), "the writes never ended");
            if now <= machine.now() {
                continue;
            }
            machine.run_until(now, &[], &mut ()).unwrap();
            let (live, before) = (machine.images().eeprom, machine.now());
            let kept = images(&machine).unwrap().eeprom;
            for (at, bytes) in [(0x100, b"walker"), (0x180, b"second")] {
                let whole = |image: &[u8]| {
                    let page = &image[at..at + 6];
                    page == bytes || page == [0xFF; 6]
                };
                assert!(whole(&kept[..]));
                torn += u32::from(!whole(&live[..]));
            }
            assert_eq!(machine.now(), before);
        }
        assert!(torn > 10, "caught {torn} writes partway");
    }
}
