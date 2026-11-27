use anyhow::{ensure, Context, Result};
use borsh::{BorshDeserialize, BorshSerialize};
use hs_core::{Images, Machine};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

const IMAGE_LIMIT: u64 = 16 * 1024 * 1024;
const LEGACY_COMPANION_MAGIC: &[u8; 8] = b"HSTEPnv1";
const COMPANION_MAGIC: &[u8; 8] = b"HSTEPnv2";
// Factory defaults from BMA150::new (registers 0x0b..=0x1d).
const DEFAULT_SENSOR_NV: [u8; 19] = [
    3, 20, 150, 160, 150, 0, 0, 162, 13, 0x0e, 0x80, 0, 0, 0, 0, 128, 128, 128, 0,
];

#[derive(Clone)]
pub(crate) struct Persistent {
    pub firmware_origin: [u8; 32],
    pub flash: Vec<u8>,
    pub eeprom: Vec<u8>,
    pub status: u8,
    pub sensor: Vec<u8>,
}

#[derive(Clone, BorshSerialize, BorshDeserialize)]
struct Companion {
    firmware_origin: [u8; 32],
    flash: Option<Vec<u8>>,
    status: u8,
    sensor: Vec<u8>,
}

#[derive(Clone, BorshSerialize, BorshDeserialize)]
struct LegacyPersistent {
    firmware_origin: [u8; 32],
    flash: Vec<u8>,
    eeprom: Vec<u8>,
    status: u8,
    sensor: Vec<u8>,
}

#[derive(BorshSerialize, BorshDeserialize)]
struct LegacyTransaction {
    previous_eeprom: [u8; 32],
    previous_companion: Option<[u8; 32]>,
    next: LegacyPersistent,
}

impl Persistent {
    pub fn capture(machine: &Machine, firmware_origin: [u8; 32]) -> Self {
        Self {
            firmware_origin,
            flash: machine.firmware().to_vec(),
            eeprom: machine.eeprom().to_vec(),
            status: machine.eeprom_status(),
            sensor: machine.sensor_nonvolatile().to_vec(),
        }
    }

    fn companion(&self) -> Option<Companion> {
        let flash_changed = hash(&self.flash) != self.firmware_origin;
        let sensor_changed = self.sensor.as_slice() != DEFAULT_SENSOR_NV;
        (flash_changed || self.status != 0 || sensor_changed).then(|| Companion {
            firmware_origin: self.firmware_origin,
            flash: flash_changed.then(|| self.flash.clone()),
            status: self.status,
            sensor: self.sensor.clone(),
        })
    }
}

impl Companion {
    fn machine(&self, firmware: &[u8], eeprom: &[u8]) -> Result<Machine> {
        // Re-flash with the supplied firmware bytes when the image on disk changed;
        // preserve guest self-programmed flash only when the origin still matches.
        let active_flash = match &self.flash {
            Some(flash) if self.firmware_origin == hash(firmware) => flash.as_slice(),
            _ => firmware,
        };
        Ok(Machine::new(Images {
            firmware: active_flash,
            eeprom,
            eeprom_status: self.status,
            sensor_nonvolatile: Some(&self.sensor),
        })?)
    }
}

fn decode_companion(bytes: &[u8]) -> Result<Companion> {
    if bytes.len() >= 8 && &bytes[..8] == COMPANION_MAGIC {
        return unpack(COMPANION_MAGIC, bytes);
    }
    let legacy: LegacyPersistent = unpack(LEGACY_COMPANION_MAGIC, bytes)?;
    let flash_changed = hash(&legacy.flash) != legacy.firmware_origin;
    Ok(Companion {
        firmware_origin: legacy.firmware_origin,
        flash: flash_changed.then_some(legacy.flash),
        status: legacy.status,
        sensor: legacy.sensor,
    })
}

pub(crate) struct Binding {
    pub path: PathBuf,
    expected: [u8; 32],
}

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

fn adjacent(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("File has no parent folder")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub(crate) fn pack<T: BorshSerialize>(magic: &[u8; 8], value: &T) -> Result<Vec<u8>> {
    let body = borsh::to_vec(value)?;
    let mut bytes = magic.to_vec();
    bytes.extend(hash(&body));
    bytes.extend(body);
    Ok(bytes)
}

pub(crate) fn unpack<T: BorshDeserialize>(magic: &[u8; 8], bytes: &[u8]) -> Result<T> {
    ensure!(
        bytes.len() >= 40 && &bytes[..8] == magic,
        "Unsupported file format"
    );
    ensure!(
        bytes[8..40] == hash(&bytes[40..]),
        "File checksum does not match"
    );
    Ok(borsh::from_slice(&bytes[40..])?)
}

impl Binding {
    pub fn open(path: &Path, create: bool, firmware: &[u8]) -> Result<(Self, Machine)> {
        let path = if create {
            let parent = path
                .parent()
                .context("EEPROM has no parent folder")?
                .canonicalize()?;
            parent.join(path.file_name().context("Choose an EEPROM filename")?)
        } else {
            path.canonicalize()?
        };
        if create {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            file.write_all(&[0xff; 65_536])?;
            file.sync_all()?;
        }
        recover_legacy_pending(&path)?;
        let eeprom = read(&path)?;
        ensure!(eeprom.len() == 65_536, "EEPROM must contain 65,536 bytes");
        let companion_path = adjacent(&path, ".hachistep");
        let machine = match optional(&companion_path)? {
            Some(bytes) => decode_companion(&bytes)?.machine(firmware, &eeprom)?,
            None => Machine::new(Images {
                firmware,
                eeprom: &eeprom,
                eeprom_status: 0,
                sensor_nonvolatile: None,
            })?,
        };
        let binding = Self {
            path,
            expected: hash(&eeprom),
        };
        Ok((binding, machine))
    }

    pub fn commit(&mut self, next: Persistent) -> Result<()> {
        let current = read(&self.path)?;
        ensure!(
            hash(&current) == self.expected,
            "EEPROM changed outside hachistep. Use Save EEPROM As to keep this session"
        );
        atomic(&self.path, &next.eeprom)?;
        let companion_path = adjacent(&self.path, ".hachistep");
        if let Some(companion) = next.companion() {
            atomic(&companion_path, &pack(COMPANION_MAGIC, &companion)?)?;
        } else if companion_path.exists() {
            let _ = fs::remove_file(&companion_path);
        }
        self.expected = hash(&next.eeprom);
        Ok(())
    }

    pub fn save_as(&mut self, path: &Path, next: Persistent, firmware: &[u8]) -> Result<()> {
        if path.canonicalize().ok().as_ref() == Some(&self.path) {
            return self.commit(next);
        }
        let (mut replacement, _) = Self::open(path, !path.exists(), firmware)?;
        replacement.commit(next)?;
        *self = replacement;
        Ok(())
    }
}

fn recover_legacy_pending(path: &Path) -> Result<()> {
    let pending = adjacent(path, ".hachistep.pending");
    let Some(bytes) = optional(&pending)? else {
        return Ok(());
    };
    let transaction: LegacyTransaction = unpack(b"HSTEPtx1", &bytes)?;
    let current = hash(&read(path)?);
    if current == transaction.previous_eeprom || current == hash(&transaction.next.eeprom) {
        atomic(path, &transaction.next.eeprom)?;
        let next = Persistent {
            firmware_origin: transaction.next.firmware_origin,
            flash: transaction.next.flash,
            eeprom: transaction.next.eeprom,
            status: transaction.next.status,
            sensor: transaction.next.sensor,
        };
        let companion_path = adjacent(path, ".hachistep");
        if let Some(companion) = next.companion() {
            atomic(&companion_path, &pack(COMPANION_MAGIC, &companion)?)?;
        }
    }
    let _ = fs::remove_file(pending);
    Ok(())
}

fn optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
