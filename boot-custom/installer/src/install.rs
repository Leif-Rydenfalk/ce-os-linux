//! [neon] author: neon
//! Step 4 — Deterministic Install Manifest, SHA-256 SquashFS Verifier, Dry-Run/Live
//! Execution Engine, and Post-Install Bootability Verifier (`src/install.rs`).
//!
//! Safety & Sovereignty Guarantees:
//! 1. Every install plan (`ce-install-plan.json`) is canonically signed with the target
//!    device's real Ed25519 sovereign controller key and bound to a verified `ce-cap/v1`
//!    capability token.
//! 2. All SquashFS layers are streaming SHA-256 verified BEFORE any partition or unpack
//!    operation runs.
//! 3. Target disks are re-validated against USB/boot-stick/mounted protections and explicit
//!    `ERASE-<DEV>` consent before touching storage.
//! 4. Dry-run mode materializes the complete target rootfs tree (`greetd`, `ce-os-shell`
//!    skin, GRUB2 obsidian theme, Plymouth orbital splash, NetworkManager Wi-Fi, Ed25519
//!    identity, owner ceilings, Builder Kit, systemd linger) inside `--target-root` and
//!    runs full post-install bootability verification.

use crate::cap::{
    now_unix, verify_detached_signature, CapabilityToken, SovereignIdentity,
    SovereignPublicIdentity, SCOPE_INSTALL_BOOT, SCOPE_INSTALL_DISK, SCOPE_INSTALL_ROOTFS,
    SCOPE_OS_CEILING_SET, SCOPE_OS_SKIN_SET,
};
use crate::disk::{validate_target_selection, EvaluatedDisk, FirmwareMode};
use crate::network::{
    sanitize_dns_label, BuildServerProfile, BuilderKitConfig, NetworkAndBuilderPlan,
    OwnerCeilings, WifiConfig,
};
use crate::profile::{DeviceRole, InstallProfile};
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const PLAN_SCHEMA_VERSION: &str = "ce-install-plan/v1";

static INSTALL_ATOMIC_SEQ: AtomicU64 = AtomicU64::new(0);

/// [neon][BLOCKER-OS-4] Power-loss-safe durable atomic file write:
/// writes to a unique sibling temp file, calls `sync_all()`, atomically `rename()`s
/// into place, and calls `sync_all()` on the parent directory.
pub fn atomic_write_durable(
    path: &Path,
    data: impl AsRef<[u8]>,
    mode: Option<u32>,
) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("failed to create parent directory {}", parent.display()))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let seq = INSTALL_ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let _ = fs::remove_file(&tmp_path);

    let res = (|| -> Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(m);
        }
        let mut f = opts
            .open(&tmp_path)
            .with_context(|| format!("failed to create temp file {}", tmp_path.display()))?;
        f.write_all(data.as_ref())
            .with_context(|| format!("failed to write temp file {}", tmp_path.display()))?;
        f.sync_all()
            .with_context(|| format!("failed to fsync temp file {}", tmp_path.display()))?;
        drop(f);
        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp_path, fs::Permissions::from_mode(m))?;
        }
        fs::rename(&tmp_path, path).with_context(|| {
            format!(
                "failed to atomically rename {} -> {}",
                tmp_path.display(),
                path.display()
            )
        })?;
        if let Ok(dir_fd) = File::open(parent) {
            let _ = dir_fd.sync_all();
        }
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SquashFsLayer {
    pub name: String,
    pub path: PathBuf,
    pub expected_sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartitionSpec {
    pub index: u8,
    pub label: String,
    pub fs_type: String,
    pub mountpoint: String,
    pub size_spec: String,
    pub flags: Vec<String>,
}

/// Complete headless/automated or wizard-collected install request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallRequest {
    pub target_disk: String,
    pub consent_token: String,
    pub firmware: FirmwareMode,
    pub skin_id: String,
    pub role: DeviceRole,
    pub username: String,
    pub mesh_name: String,
    pub wifi: Option<WifiConfig>,
    pub ceilings: OwnerCeilings,
    pub builder_kit: BuilderKitConfig,
    pub squashfs_layers: Vec<SquashFsLayer>,
    /// [neon] Optional Defab Org Owner root Ed25519 public key (hex) provisioned during USB-C install.
    #[serde(default)]
    pub owner_org_pk_hex: Option<String>,
    /// [neon] Local LAN Build-Server Mode profile (compiles & installs locally on laptop CPU/NVMe).
    #[serde(default)]
    pub build_server: BuildServerProfile,
}

/// Deterministic, cryptographically signed install manifest (`ce-install-plan.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPlan {
    pub schema_version: String,
    pub generated_at_unix: u64,
    pub generator: String,
    pub sovereign_identity: SovereignPublicIdentity,
    pub target_disk: EvaluatedDisk,
    pub firmware: FirmwareMode,
    pub partitions: Vec<PartitionSpec>,
    pub profile: InstallProfile,
    pub network_and_builder: NetworkAndBuilderPlan,
    pub squashfs_layers: Vec<SquashFsLayer>,
    pub capability: CapabilityToken,
    pub plan_digest_sha256: String,
    pub signature_hex: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionMode {
    /// Materialize full target rootfs tree safely in `target_root` without wiping host block devices.
    DryRun,
    /// Real destructive disk wipe + GPT/MBR partition + mkfs + unsquashfs + grub-install (Linux root only).
    Live,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepOutcome {
    pub step: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootabilityCheck {
    pub item: String,
    pub path: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootabilityReport {
    pub target_root: PathBuf,
    pub bootable: bool,
    pub checks: Vec<BootabilityCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallExecutionReport {
    pub mode: String,
    pub target_root: PathBuf,
    pub plan_path: PathBuf,
    pub steps: Vec<StepOutcome>,
    pub bootability: BootabilityReport,
}

/// Compute streaming SHA-256 digest and exact byte length of a file (64 KiB chunks).
pub fn sha256_file(path: &Path) -> Result<(String, u64)> {
    let mut file = File::open(path)
        .with_context(|| format!("failed to open SquashFS layer {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

/// Verify every SquashFS layer against its declared SHA-256 digest before touching any disk.
pub fn verify_squashfs_layers(layers: &[SquashFsLayer]) -> Result<Vec<(String, String, u64)>> {
    if layers.is_empty() {
        return Err(anyhow!(
            "install plan contains zero SquashFS layers; refusing unverified install"
        ));
    }
    let mut verified = Vec::with_capacity(layers.len());
    for layer in layers {
        let (actual_sha, actual_size) = sha256_file(&layer.path)?;
        if actual_sha != layer.expected_sha256.to_ascii_lowercase() {
            return Err(anyhow!(
                "SHA-256 mismatch on SquashFS layer '{}' ({}): expected {}, got {}",
                layer.name,
                layer.path.display(),
                layer.expected_sha256,
                actual_sha
            ));
        }
        if layer.size_bytes > 0 && actual_size != layer.size_bytes {
            return Err(anyhow!(
                "size mismatch on SquashFS layer '{}': expected {} bytes, got {} bytes",
                layer.name,
                layer.size_bytes,
                actual_size
            ));
        }
        verified.push((layer.name.clone(), actual_sha, actual_size));
    }
    Ok(verified)
}

pub fn build_partition_table(firmware: FirmwareMode) -> Vec<PartitionSpec> {
    match firmware {
        FirmwareMode::Uefi => vec![
            PartitionSpec {
                index: 1,
                label: "CE_OS_EFI".to_string(),
                fs_type: "fat32".to_string(),
                mountpoint: "/boot/efi".to_string(),
                size_spec: "1MiB..257MiB".to_string(),
                flags: vec!["esp".to_string(), "boot".to_string()],
            },
            PartitionSpec {
                index: 2,
                label: "CE_OS_ROOT".to_string(),
                fs_type: "ext4".to_string(),
                mountpoint: "/".to_string(),
                size_spec: "257MiB..100%".to_string(),
                flags: vec!["root".to_string()],
            },
        ],
        FirmwareMode::BiosCsm => vec![PartitionSpec {
            index: 1,
            label: "CE_OS_ROOT".to_string(),
            fs_type: "ext4".to_string(),
            mountpoint: "/".to_string(),
            size_spec: "1MiB..100%".to_string(),
            flags: vec!["boot".to_string(), "root".to_string()],
        }],
    }
}

impl InstallPlan {
    /// Compute canonical SHA-256 digest of all deterministic plan fields (excluding signature).
    pub fn compute_canonical_digest(&self) -> Result<String> {
        #[derive(Serialize)]
        struct CanonicalPayload<'a> {
            schema_version: &'a str,
            generated_at_unix: u64,
            generator: &'a str,
            sovereign_identity: &'a SovereignPublicIdentity,
            target_disk_path: &'a str,
            target_disk_fingerprint: &'a str,
            firmware: FirmwareMode,
            partitions: &'a [PartitionSpec],
            profile: &'a InstallProfile,
            network_and_builder: &'a NetworkAndBuilderPlan,
            squashfs_layers: &'a [SquashFsLayer],
            capability_signature: &'a str,
        }
        let canonical = CanonicalPayload {
            schema_version: &self.schema_version,
            generated_at_unix: self.generated_at_unix,
            generator: &self.generator,
            sovereign_identity: &self.sovereign_identity,
            target_disk_path: &self.target_disk.device.path,
            target_disk_fingerprint: &self.target_disk.fingerprint_sha256,
            firmware: self.firmware,
            partitions: &self.partitions,
            profile: &self.profile,
            network_and_builder: &self.network_and_builder,
            squashfs_layers: &self.squashfs_layers,
            capability_signature: &self.capability.signature_hex,
        };
        let bytes = serde_json::to_vec(&canonical)?;
        Ok(hex::encode(Sha256::digest(&bytes)))
    }

    /// Build and cryptographically sign a deterministic `InstallPlan`.
    pub fn build_signed(
        req: &InstallRequest,
        inventory: &[EvaluatedDisk],
        identity: &SovereignIdentity,
        cap_override: Option<CapabilityToken>,
    ) -> Result<Self> {
        let target_disk =
            validate_target_selection(inventory, &req.target_disk, &req.consent_token)?;
        let profile = InstallProfile {
            skin_id: req.skin_id.clone(),
            role: req.role,
            username: if req.username.trim().is_empty() {
                "ce-os".to_string()
            } else {
                req.username.trim().to_string()
            },
        };
        // Validate skin exists immediately
        let _ = profile.skin()?;

        let slug = sanitize_dns_label(&req.mesh_name);
        let effective_owner_pk = req
            .owner_org_pk_hex
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .or_else(|| std::env::var("CE_DEFAB_OWNER_PK").ok().filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| identity.public_key_hex.clone());
        let mut build_server = req.build_server.clone();
        if build_server.owner_root_pk_hex.trim().is_empty() {
            build_server.owner_root_pk_hex = effective_owner_pk;
        }
        let network_and_builder = NetworkAndBuilderPlan {
            mesh_name: slug.clone(),
            mesh_domain: format!("{slug}.ce-net.com"),
            wifi: req.wifi.clone(),
            ceilings: req.ceilings.clone(),
            builder_kit: req.builder_kit.clone(),
            build_server,
        };

        const MIN_SANE_UNIX_EPOCH: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z
        const TEN_YEAR_TTL_SECS: u64 = 10 * 365 * 86_400;
        let cap_ttl = cmos_safe_ttl(now_unix(), TEN_YEAR_TTL_SECS, MIN_SANE_UNIX_EPOCH);
        let capability = cap_override.unwrap_or_else(|| identity.mint_install_capability(cap_ttl));
        let partitions = build_partition_table(req.firmware);

        let mut plan = Self {
            schema_version: PLAN_SCHEMA_VERSION.to_string(),
            generated_at_unix: now_unix(),
            generator: "ce-installer 0.1.0 [neon]".to_string(),
            sovereign_identity: identity.public_identity(),
            target_disk,
            firmware: req.firmware,
            partitions,
            profile,
            network_and_builder,
            squashfs_layers: req.squashfs_layers.clone(),
            capability,
            plan_digest_sha256: String::new(),
            signature_hex: String::new(),
        };

        let digest = plan.compute_canonical_digest()?;
        plan.signature_hex = identity.sign_bytes(digest.as_bytes());
        plan.plan_digest_sha256 = digest;
        Ok(plan)
    }

    /// Verify both the Ed25519 signature over `ce-install-plan.json` and the attached `ce-cap/v1` chain.
    pub fn verify_integrity(&self, trusted_roots_hex: &[String]) -> Result<()> {
        if self.schema_version != PLAN_SCHEMA_VERSION {
            return Err(anyhow!(
                "unsupported install plan schema '{}'",
                self.schema_version
            ));
        }
        let recomputed = self.compute_canonical_digest()?;
        if recomputed != self.plan_digest_sha256 {
            return Err(anyhow!(
                "install plan digest mismatch: expected {}, recomputed {}",
                self.plan_digest_sha256,
                recomputed
            ));
        }
        verify_detached_signature(
            &self.sovereign_identity.public_key_hex,
            recomputed.as_bytes(),
            &self.signature_hex,
        )
        .context("install plan Ed25519 signature invalid")?;

        self.capability
            .verify(
                trusted_roots_hex,
                &self.sovereign_identity.node_id,
                &[
                    SCOPE_INSTALL_DISK,
                    SCOPE_INSTALL_ROOTFS,
                    SCOPE_INSTALL_BOOT,
                    SCOPE_OS_SKIN_SET,
                    SCOPE_OS_CEILING_SET,
                ],
                now_unix(),
            )
            .context("ce-cap/v1 capability verification failed")?;

        Ok(())
    }
}

/// Execute a verified `InstallPlan` in DryRun (safe target-rootfs materialization) or Live mode.
pub fn execute_install(
    plan: &InstallPlan,
    identity: &SovereignIdentity,
    mode: ExecutionMode,
    target_root: &Path,
    boot_custom_assets_dir: Option<&Path>,
) -> Result<InstallExecutionReport> {
    let mut steps = Vec::new();

    // 1. Verify Ed25519 manifest signature + ce-cap/v1 capability
    let trusted = vec![identity.public_key_hex.clone()];
    plan.verify_integrity(&trusted)?;
    steps.push(StepOutcome {
        step: "verify-capability-and-manifest".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "Ed25519 signature + ce-cap/v1 verified for {}",
            plan.sovereign_identity.node_id
        ),
    });

    // 2. Re-verify disk safety unconditionally
    if !plan.target_disk.safe_target {
        return Err(anyhow!(
            "REFUSED: target disk {} is marked unsafe/protected",
            plan.target_disk.device.path
        ));
    }
    steps.push(StepOutcome {
        step: "verify-disk-safety".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "Target {} ({}) verified safe (consent={})",
            plan.target_disk.device.path, plan.target_disk.size_gb, plan.target_disk.consent_token
        ),
    });

    // 3. Streaming SHA-256 verification of all SquashFS layers BEFORE touching target
    let verified_layers = verify_squashfs_layers(&plan.squashfs_layers)?;
    steps.push(StepOutcome {
        step: "verify-squashfs-sha256".to_string(),
        status: "ok".to_string(),
        detail: format!("Verified {} SquashFS layer(s) via SHA-256", verified_layers.len()),
    });

    // 4. Partition & unpack stage
    match mode {
        ExecutionMode::DryRun => {
            fs::create_dir_all(target_root)?;
            let layers_dir = target_root.join("var/lib/ce-os/verified-layers");
            fs::create_dir_all(&layers_dir)?;
            for (name, sha, size) in &verified_layers {
                atomic_write_durable(
                    &layers_dir.join(format!("{name}.sha256")),
                    format!("{sha}  {name} ({size} bytes)\n"),
                    Some(0o644),
                )?;
            }
            steps.push(StepOutcome {
                step: "partition-and-unpack".to_string(),
                status: "dry-run-ok".to_string(),
                detail: format!(
                    "Dry-run materialized {} partition layout & {} verified layer receipts in {}",
                    plan.firmware.label(),
                    verified_layers.len(),
                    target_root.display()
                ),
            });
        }
        ExecutionMode::Live => {
            execute_live_partition_and_unpack(plan, target_root)?;
            steps.push(StepOutcome {
                step: "partition-and-unpack".to_string(),
                status: "ok".to_string(),
                detail: format!(
                    "Partitioned {} ({}) and unpacked {} SquashFS layer(s)",
                    plan.target_disk.device.path,
                    plan.firmware.label(),
                    verified_layers.len()
                ),
            });
        }
    }

    // 5. Provision Sovereign Ed25519 Identity, ce-cap/v1 token & Defab Org Owner full cap
    let id_dir = target_root.join("etc/ce-os/identity");
    identity.write_to_dir(&id_dir)?;
    atomic_write_durable(
        &id_dir.join("root-install.cap.json"),
        serde_json::to_string_pretty(&plan.capability)?,
        Some(0o600),
    )?;
    const MIN_SANE_UNIX_EPOCH: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z
    const TEN_YEAR_TTL_SECS: u64 = 10 * 365 * 86_400;
    let owner_ttl = cmos_safe_ttl(now_unix(), TEN_YEAR_TTL_SECS, MIN_SANE_UNIX_EPOCH);
    let defab_owner_cap = identity.mint_defab_owner_capability(
        &identity.verifying_key,
        plan.sovereign_identity.node_id.clone(),
        owner_ttl,
    );
    atomic_write_durable(
        &id_dir.join("defab-owner.cap.json"),
        serde_json::to_string_pretty(&defab_owner_cap)?,
        Some(0o600),
    )?;
    steps.push(StepOutcome {
        step: "provision-sovereign-identity".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "Provisioned Ed25519 sovereign key, ce-cap/v1 & Defab Org Owner full cap for {}",
            identity.node_id
        ),
    });

    // 6. Write Skin, Profile, Greetd, Mesh, Owner Ceilings, and Builder Kit
    let ce_etc = target_root.join("etc/ce-os");
    fs::create_dir_all(&ce_etc)?;
    atomic_write_durable(
        &ce_etc.join("skin.toml"),
        plan.profile.render_skin_selection_toml()?,
        Some(0o644),
    )?;
    atomic_write_durable(
        &ce_etc.join("profile.toml"),
        plan.profile.render_profile_toml(
            &plan.sovereign_identity.node_id,
            &plan.network_and_builder.mesh_name,
        )?,
        Some(0o644),
    )?;
    atomic_write_durable(
        &ce_etc.join("mesh.toml"),
        plan.network_and_builder.render_mesh_toml(
            &plan.sovereign_identity.node_id,
            &plan.sovereign_identity.public_key_hex,
        ),
        Some(0o644),
    )?;
    atomic_write_durable(
        &ce_etc.join("owner-ceilings.toml"),
        plan.network_and_builder.ceilings.render_toml(),
        Some(0o644),
    )?;
    atomic_write_durable(
        &ce_etc.join("builder-kit.toml"),
        plan.network_and_builder
            .builder_kit
            .render_toml(&plan.sovereign_identity.node_id),
        Some(0o644),
    )?;
    let effective_owner_pk = if plan
        .network_and_builder
        .build_server
        .owner_root_pk_hex
        .trim()
        .is_empty()
    {
        plan.sovereign_identity.public_key_hex.as_str()
    } else {
        plan.network_and_builder
            .build_server
            .owner_root_pk_hex
            .as_str()
    };
    atomic_write_durable(
        &ce_etc.join("build-server.toml"),
        plan.network_and_builder
            .build_server
            .render_build_server_toml(&plan.sovereign_identity.node_id, effective_owner_pk),
        Some(0o644),
    )?;
    atomic_write_durable(
        &ce_etc.join("owner-policy.toml"),
        plan.network_and_builder.build_server.render_owner_policy_toml(
            &plan.sovereign_identity.node_id,
            &plan.sovereign_identity.public_key_hex,
            effective_owner_pk,
        ),
        Some(0o644),
    )?;

    if plan.network_and_builder.builder_kit.enabled
        && plan.network_and_builder.builder_kit.one_command_ce_publish
    {
        let bin_dir = target_root.join("usr/local/bin");
        fs::create_dir_all(&bin_dir)?;
        let pub_path = bin_dir.join("ce-publish");
        atomic_write_durable(
            &pub_path,
            plan.network_and_builder
                .builder_kit
                .render_ce_publish_script(),
            Some(0o755),
        )?;
    }

    // greetd config
    let greetd_dir = target_root.join("etc/greetd");
    fs::create_dir_all(&greetd_dir)?;
    atomic_write_durable(
        &greetd_dir.join("config.toml"),
        plan.profile.render_greetd_config()?,
        Some(0o644),
    )?;

    // NetworkManager Wi-Fi profile (0600, created atomically with 0600 from inception)
    if let Some(wifi) = &plan.network_and_builder.wifi {
        let nm_dir = target_root.join("etc/NetworkManager/system-connections");
        fs::create_dir_all(&nm_dir)?;
        let nm_path = nm_dir.join(wifi.filename());
        atomic_write_durable(&nm_path, wifi.render_nmconnection(), Some(0o600))?;
    }
    steps.push(StepOutcome {
        step: "write-os-config-and-greetd".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "Applied skin='{}', role='{}', greetd, owner-ceilings, builder_kit={}",
            plan.profile.skin_id,
            plan.profile.role.id(),
            plan.network_and_builder.builder_kit.enabled
        ),
    });

    // 7. Install Custom GRUB2 obsidian theme & Custom Plymouth orbital splash into target_root
    provision_boot_themes(target_root, boot_custom_assets_dir)?;
    steps.push(StepOutcome {
        step: "install-grub-and-plymouth".to_string(),
        status: "ok".to_string(),
        detail: "Installed obsidian GRUB2 theme + orbital Plymouth splash + plymouthd.conf"
            .to_string(),
    });

    // 8. Provision systemd linger & sovereign controller / ce-scale services
    provision_systemd_units(target_root, &plan.profile.username, plan.profile.role)?;
    steps.push(StepOutcome {
        step: "enable-systemd-linger-and-services".to_string(),
        status: "ok".to_string(),
        detail: format!(
            "Enabled systemd linger for '{}' + ce-sovereign-controller.service + ce-scale-worker.service",
            plan.profile.username
        ),
    });

    // 9. Write signed ce-install-plan.json receipt inside target rootfs
    let plan_path = ce_etc.join("ce-install-plan.json");
    atomic_write_durable(&plan_path, serde_json::to_string_pretty(plan)?, Some(0o644))?;

    // 10. Post-install bootability verification
    let bootability = verify_bootability(target_root)?;
    steps.push(StepOutcome {
        step: "verify-post-install-bootability".to_string(),
        status: if bootability.bootable { "ok" } else { "failed" }.to_string(),
        detail: format!(
            "{}/{} bootability checks passed",
            bootability.checks.iter().filter(|c| c.passed).count(),
            bootability.checks.len()
        ),
    });

    if !bootability.bootable {
        return Err(anyhow!(
            "post-install bootability check failed in {}",
            target_root.display()
        ));
    }

    Ok(InstallExecutionReport {
        mode: match mode {
            ExecutionMode::DryRun => "dry-run".to_string(),
            ExecutionMode::Live => "live".to_string(),
        },
        target_root: target_root.to_path_buf(),
        plan_path,
        steps,
        bootability,
    })
}

fn provision_boot_themes(target_root: &Path, boot_custom_dir: Option<&Path>) -> Result<()> {
    let grub_theme_dir = target_root.join("boot/grub/themes/ce-os");
    let etc_default = target_root.join("etc/default");
    let plymouth_dir = target_root.join("usr/share/plymouth/themes/ce-os");
    let etc_plymouth = target_root.join("etc/plymouth");
    let initramfs_hooks = target_root.join("etc/initramfs-tools/hooks");

    fs::create_dir_all(&grub_theme_dir)?;
    fs::create_dir_all(&etc_default)?;
    fs::create_dir_all(&plymouth_dir)?;
    fs::create_dir_all(&etc_plymouth)?;
    fs::create_dir_all(&initramfs_hooks)?;

    // Copy real theme files if boot_custom_dir provided, otherwise write embedded canonical copies
    let copied_grub = boot_custom_dir
        .map(|d| d.join("grub/ce-os-theme/theme.txt"))
        .filter(|p| p.exists());
    if let Some(src) = copied_grub {
        fs::copy(src, grub_theme_dir.join("theme.txt"))?;
        let cfg_src = boot_custom_dir
            .unwrap()
            .join("grub/ce-os-theme/grub-ce-os.cfg");
        if cfg_src.exists() {
            fs::copy(cfg_src, target_root.join("boot/grub/grub.cfg"))?;
        }
    } else {
        atomic_write_durable(
            &grub_theme_dir.join("theme.txt"),
            include_str!("../../grub/ce-os-theme/theme.txt"),
            Some(0o644),
        )?;
        atomic_write_durable(
            &target_root.join("boot/grub/grub.cfg"),
            include_str!("../../grub/ce-os-theme/grub-ce-os.cfg"),
            Some(0o644),
        )?;
    }

    atomic_write_durable(
        &etc_default.join("grub"),
        "# [neon] author: neon — Provisioned by ce-installer\n\
         GRUB_DISTRIBUTOR=\"ce-os\"\n\
         GRUB_DEFAULT=0\n\
         GRUB_TIMEOUT=4\n\
         GRUB_TIMEOUT_STYLE=menu\n\
         GRUB_GFXMODE=\"1280x720,1920x1080,auto\"\n\
         GRUB_GFXPAYLOAD_LINUX=keep\n\
         GRUB_THEME=\"/boot/grub/themes/ce-os/theme.txt\"\n\
         GRUB_DISABLE_OS_PROBER=true\n\
         GRUB_DISABLE_RECOVERY=true\n\
         GRUB_CMDLINE_LINUX_DEFAULT=\"quiet splash plymouth.enable=1 vt.global_cursor_default=0 loglevel=3 rd.systemd.show_status=auto\"\n",
        Some(0o644),
    )?;

    atomic_write_durable(
        &plymouth_dir.join("ce-os.plymouth"),
        include_str!("../../plymouth/ce-os-splash/ce-os.plymouth"),
        Some(0o644),
    )?;
    atomic_write_durable(
        &plymouth_dir.join("ce-os.script"),
        include_str!("../../plymouth/ce-os-splash/ce-os.script"),
        Some(0o644),
    )?;
    atomic_write_durable(
        &etc_plymouth.join("plymouthd.conf"),
        "# [neon] author: neon — Provisioned by ce-installer\n\
         [Daemon]\n\
         Theme=ce-os\n\
         ShowDelay=0\n\
         DeviceTimeout=5\n",
        Some(0o644),
    )?;

    let hook_path = initramfs_hooks.join("ce-os-plymouth");
    atomic_write_durable(
        &hook_path,
        include_str!("../../plymouth/ce-os-splash/initramfs-hook-ce-os-plymouth"),
        Some(0o755),
    )?;

    // Generate actual PNG sprites for GRUB + Plymouth inside target_root
    crate::preview::render_boot_assets(Some(&grub_theme_dir), Some(&plymouth_dir))?;

    Ok(())
}

fn provision_systemd_units(target_root: &Path, username: &str, role: DeviceRole) -> Result<()> {
    let linger_dir = target_root.join("var/lib/systemd/linger");
    fs::create_dir_all(&linger_dir)?;
    atomic_write_durable(&linger_dir.join(username), "", Some(0o644))?;

    let sys_dir = target_root.join("etc/systemd/system");
    let wants_dir = sys_dir.join("multi-user.target.wants");
    let timers_wants_dir = sys_dir.join("timers.target.wants");
    fs::create_dir_all(&wants_dir)?;
    fs::create_dir_all(&timers_wants_dir)?;

    let controller_unit = "\
# [neon] author: neon — Sovereign Local Device Controller
[Unit]
Description=ce-os Sovereign Controller (Ed25519 Capability Root)
After=network-online.target local-fs.target
Wants=network-online.target

[Service]
Type=simple
ExecStartPre=/bin/sh -c 'plymouth display-message --text=\"Starting sovereign controller...\" 2>/dev/null || true'
ExecStart=/usr/local/bin/ce-sovereign-controller --identity /etc/ce-os/identity --ceilings /etc/ce-os/owner-ceilings.toml
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
";
    atomic_write_durable(
        &sys_dir.join("ce-sovereign-controller.service"),
        controller_unit,
        Some(0o644),
    )?;

    let worker_unit = format!(
        "# [neon] author: neon — ce-scale Mesh Node ({role})
[Unit]
Description=ce-scale Sovereign Mesh Fabric ({role})
After=ce-sovereign-controller.service network-online.target
Requires=ce-sovereign-controller.service

[Service]
Type=simple
ExecStartPre=/bin/sh -c 'plymouth display-message --text=\"Joining ce-scale mesh...\" 2>/dev/null || true'
ExecStart=/usr/local/bin/ce-scale-worker --profile /etc/ce-os/profile.toml --ceilings /etc/ce-os/owner-ceilings.toml
Restart=always
RestartSec=3

[Install]
WantedBy=multi-user.target
",
        role = role.id()
    );
    atomic_write_durable(
        &sys_dir.join("ce-scale-worker.service"),
        worker_unit,
        Some(0o644),
    )?;

    // Provision Remote OTA units (Flash Once, Update Forever) + initial confirmed Slot A
    crate::ota::bootstrap_ota_in_rootfs(target_root)?;

    // Record enabled unit symlinks cleanly (replace if already present)
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        for svc in [
            "ce-sovereign-controller.service",
            "ce-scale-worker.service",
        ] {
            let link = wants_dir.join(svc);
            let _ = fs::remove_file(&link);
            symlink(format!("/etc/systemd/system/{svc}"), &link)?;
        }
    }

    Ok(())
}

/// Compute a CMOS-0271-safe TTL: if the local RTC reset to 1970 (`now < min_sane_epoch`),
/// extend the TTL so `expires_at` still lands `desired_ttl_secs` past `min_sane_epoch` once NTP heals.
pub fn cmos_safe_ttl(now: u64, desired_ttl_secs: u64, min_sane_epoch: u64) -> u64 {
    if now < min_sane_epoch {
        (min_sane_epoch - now).saturating_add(desired_ttl_secs)
    } else {
        desired_ttl_secs
    }
}

/// Render a deterministic UUID-based `/etc/fstab` for crash-resilient bare-metal boots.
pub fn render_fstab(root_uuid: &str, efi_uuid: Option<&str>) -> String {
    let mut out = String::from(
        "# /etc/fstab — generated by ce-installer [neon]\n\
         # <file system> <mount point> <type> <options> <dump> <pass>\n",
    );
    out.push_str(&format!(
        "UUID={root_uuid} / ext4 defaults,noatime,errors=remount-ro 0 1\n"
    ));
    if let Some(efi) = efi_uuid {
        out.push_str(&format!(
            "UUID={efi} /boot/efi vfat umask=0077,shortname=winnt 0 2\n"
        ));
    }
    out
}

fn execute_live_partition_and_unpack(plan: &InstallPlan, target_root: &Path) -> Result<()> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (plan, target_root);
        return Err(anyhow!(
            "live bare-metal partitioning is only supported on Linux; use --dry-run on macOS"
        ));
    }

    #[cfg(target_os = "linux")]
    {
        use std::process::Command;
        let uid = fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| {
                s.lines()
                    .find(|l| l.starts_with("Uid:"))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u32>().ok())
            })
            .unwrap_or(1000);
        if uid != 0 {
            return Err(anyhow!(
                "live installation requires root privileges (uid=0); run with sudo or use --dry-run"
            ));
        }

        let dev = &plan.target_disk.device.path;
        if !Path::new(dev).exists() {
            return Err(anyhow!("block device {dev} does not exist"));
        }

        let status = Command::new("wipefs").args(["-a", dev]).status()?;
        if !status.success() {
            return Err(anyhow!("wipefs failed on {dev}"));
        }

        match plan.firmware {
            FirmwareMode::Uefi => {
                for args in [
                    vec!["-s", dev, "mklabel", "gpt"],
                    vec!["-s", dev, "mkpart", "CE_OS_EFI", "fat32", "1MiB", "257MiB"],
                    vec!["-s", dev, "set", "1", "esp", "on"],
                    vec!["-s", dev, "mkpart", "CE_OS_ROOT", "ext4", "257MiB", "100%"],
                ] {
                    let st = Command::new("parted").args(&args).status()?;
                    if !st.success() {
                        return Err(anyhow!("parted {:?} failed", args));
                    }
                }
            }
            FirmwareMode::BiosCsm => {
                for args in [
                    vec!["-s", dev, "mklabel", "msdos"],
                    vec!["-s", dev, "mkpart", "primary", "ext4", "1MiB", "100%"],
                    vec!["-s", dev, "set", "1", "boot", "on"],
                ] {
                    let st = Command::new("parted").args(&args).status()?;
                    if !st.success() {
                        return Err(anyhow!("parted {:?} failed", args));
                    }
                }
            }
        }

        // Refresh kernel partition table & wait for udev device nodes before mkfs
        let _ = Command::new("partprobe").arg(dev).status();
        let _ = Command::new("udevadm")
            .args(["settle", "--timeout=15"])
            .status();

        let part_prefix = if dev.contains("nvme") || dev.contains("mmcblk") {
            format!("{dev}p")
        } else {
            dev.to_string()
        };
        let (efi_part, root_part) = match plan.firmware {
            FirmwareMode::Uefi => (Some(format!("{part_prefix}1")), format!("{part_prefix}2")),
            FirmwareMode::BiosCsm => (None, format!("{part_prefix}1")),
        };

        if let Some(efi) = &efi_part {
            let st = Command::new("mkfs.fat").args(["-F32", "-n", "CE_OS_EFI", efi]).status()?;
            if !st.success() {
                return Err(anyhow!("mkfs.fat failed on {efi}"));
            }
        }
        let st = Command::new("mkfs.ext4")
            .args(["-F", "-L", "CE_OS_ROOT", &root_part])
            .status()?;
        if !st.success() {
            return Err(anyhow!("mkfs.ext4 failed on {root_part}"));
        }

        // RAII mount guard: guarantees sync + recursive umount even if unpacking or grub-install fails
        struct MountGuard {
            target_root: PathBuf,
            active: bool,
        }
        impl Drop for MountGuard {
            fn drop(&mut self) {
                if self.active {
                    let _ = Command::new("sync").status();
                    let _ = Command::new("umount")
                        .args(["-R", self.target_root.to_string_lossy().as_ref()])
                        .status();
                }
            }
        }

        fs::create_dir_all(target_root)?;
        let root_str = target_root.to_string_lossy().into_owned();
        let st = Command::new("mount")
            .args([root_part.as_str(), root_str.as_str()])
            .status()?;
        if !st.success() {
            return Err(anyhow!("failed to mount {root_part}"));
        }
        let mut guard = MountGuard {
            target_root: target_root.to_path_buf(),
            active: true,
        };
        if let Some(efi) = &efi_part {
            let efi_mp = target_root.join("boot/efi");
            fs::create_dir_all(&efi_mp)?;
            let efi_str = efi_mp.to_string_lossy().into_owned();
            let st = Command::new("mount")
                .args([efi.as_str(), efi_str.as_str()])
                .status()?;
            if !st.success() {
                return Err(anyhow!("failed to mount EFI partition {efi}"));
            }
        }

        for layer in &plan.squashfs_layers {
            let layer_str = layer.path.to_string_lossy().into_owned();
            let st = Command::new("unsquashfs")
                .args(["-f", "-d", root_str.as_str(), layer_str.as_str()])
                .status()?;
            if !st.success() {
                return Err(anyhow!("unsquashfs failed on {}", layer.path.display()));
            }
        }

        // Write deterministic UUID-based /etc/fstab
        let read_uuid = |part: &str| -> Result<String> {
            let out = Command::new("blkid")
                .args(["-s", "UUID", "-o", "value", part])
                .output()?;
            let uuid = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if uuid.is_empty() {
                return Err(anyhow!("blkid returned empty UUID for {part}"));
            }
            Ok(uuid)
        };
        let root_uuid = read_uuid(&root_part)?;
        let efi_uuid = match &efi_part {
            Some(p) => Some(read_uuid(p)?),
            None => None,
        };
        fs::create_dir_all(target_root.join("etc"))?;
        atomic_write_durable(
            &target_root.join("etc/fstab"),
            render_fstab(&root_uuid, efi_uuid.as_deref()),
            Some(0o644),
        )?;

        // Install GRUB2 bootloader cleanly for UEFI (--removable fallback) or BIOS CSM
        let boot_dir = target_root.join("boot");
        let boot_dir_str = boot_dir.to_string_lossy().into_owned();
        let grub_status = match plan.firmware {
            FirmwareMode::Uefi => {
                let efi_dir_str = target_root.join("boot/efi").to_string_lossy().into_owned();
                Command::new("grub-install")
                    .args([
                        "--target=x86_64-efi",
                        "--efi-directory",
                        &efi_dir_str,
                        "--boot-directory",
                        &boot_dir_str,
                        "--removable",
                        "--recheck",
                    ])
                    .status()?
            }
            FirmwareMode::BiosCsm => Command::new("grub-install")
                .args([
                    "--target=i386-pc",
                    "--boot-directory",
                    &boot_dir_str,
                    "--recheck",
                    dev,
                ])
                .status()?,
        };
        if !grub_status.success() {
            return Err(anyhow!("grub-install failed on {dev} ({})", plan.firmware.label()));
        }

        // Flush all dirty filesystem buffers to SSD before unmounting (power-loss protection)
        let st = Command::new("sync").status()?;
        if !st.success() {
            return Err(anyhow!("sync failed after bare-metal install"));
        }
        if efi_part.is_some() {
            let efi_mp = target_root.join("boot/efi");
            let st = Command::new("umount").arg(&efi_mp).status()?;
            if !st.success() {
                return Err(anyhow!("umount {} failed", efi_mp.display()));
            }
        }
        let st = Command::new("umount").arg(target_root).status()?;
        if !st.success() {
            return Err(anyhow!("umount {} failed", target_root.display()));
        }
        guard.active = false;
        let _ = Command::new("sync").status();

        Ok(())
    }
}

/// Inspect a target rootfs and verify every required boot, theme, identity, and service artifact.
pub fn verify_bootability(target_root: &Path) -> Result<BootabilityReport> {
    let mut checks = Vec::new();

    let mut check_file = |item: &str, rel: &str, must_contain: Option<&str>| {
        let full = target_root.join(rel);
        let (passed, detail) = match fs::read_to_string(&full) {
            Ok(content) => {
                if let Some(needle) = must_contain {
                    if content.contains(needle) {
                        (true, format!("present & contains '{needle}'"))
                    } else {
                        (false, format!("missing required directive '{needle}'"))
                    }
                } else {
                    (true, format!("present ({} bytes)", content.len()))
                }
            }
            Err(e) => (false, format!("missing/unreadable: {e}")),
        };
        checks.push(BootabilityCheck {
            item: item.to_string(),
            path: rel.to_string(),
            passed,
            detail,
        });
    };

    check_file("GRUB2 Theme", "boot/grub/themes/ce-os/theme.txt", Some("desktop-color:"));
    check_file("GRUB2 Menu Config", "boot/grub/grub.cfg", Some("Boot ce-os Live"));
    check_file("GRUB2 Defaults", "etc/default/grub", Some("/boot/grub/themes/ce-os/theme.txt"));
    check_file("Plymouth Descriptor", "usr/share/plymouth/themes/ce-os/ce-os.plymouth", Some("ModuleName=script"));
    check_file("Plymouth Splash Script", "usr/share/plymouth/themes/ce-os/ce-os.script", Some("Window.SetBackgroundTopColor"));
    check_file("Plymouth Daemon Config", "etc/plymouth/plymouthd.conf", Some("Theme=ce-os"));
    check_file("Initramfs Plymouth Hook", "etc/initramfs-tools/hooks/ce-os-plymouth", Some("plymouth"));
    check_file("greetd Session Config", "etc/greetd/config.toml", Some("ce-os-shell greeter"));
    check_file("OS Skin Selection", "etc/ce-os/skin.toml", Some("[active_skin]"));
    check_file("OS Device Profile", "etc/ce-os/profile.toml", Some("[device]"));
    check_file("Owner Compute Ceilings", "etc/ce-os/owner-ceilings.toml", Some("[ceilings]"));
    check_file("Builder Kit Config", "etc/ce-os/builder-kit.toml", Some("[builder_kit]"));
    check_file("Local LAN Build-Server Config", "etc/ce-os/build-server.toml", Some("lan_only_source_sync = true"));
    check_file("Defab Org Owner Capability Policy", "etc/ce-os/owner-policy.toml", Some("bwrap+scope"));
    check_file("Defab Org Owner Full Cap Token", "etc/ce-os/identity/defab-owner.cap.json", Some("cell.build"));
    check_file("Sovereign Controller Unit", "etc/systemd/system/ce-sovereign-controller.service", Some("ce-sovereign-controller"));
    check_file("ce-scale Worker Unit", "etc/systemd/system/ce-scale-worker.service", Some("ce-scale-worker"));
    check_file("Local LAN Build-Server Unit", "etc/systemd/system/ce-build-node.service", Some("ce-build-node"));
    check_file("Remote OTA Timer", "etc/systemd/system/ce-ota.timer", Some("OnUnitActiveSec=15min"));
    check_file("OTA 120s Rollback Watchdog", "etc/systemd/system/ce-ota-watchdog.service", Some("ce-ota watchdog"));
    check_file("OTA LAN release-cache Mirror", "etc/systemd/system/ce-ota-cache.service", Some("ce-ota serve-cache"));
    check_file("GRUB A/B OTA Slot Env", "boot/grub/ce-ota-slot.env", Some("set ce_ota_slot="));

    // Verify PNG boot sprites exist and carry valid PNG magic header
    for sprite in [
        "boot/grub/themes/ce-os/background.png",
        "boot/grub/themes/ce-os/logo.png",
        "usr/share/plymouth/themes/ce-os/ring_outer.png",
        "usr/share/plymouth/themes/ce-os/logo.png",
    ] {
        let full = target_root.join(sprite);
        let ok = fs::read(&full)
            .map(|b| b.len() > 32 && &b[..8] == b"\x89PNG\r\n\x1a\n")
            .unwrap_or(false);
        checks.push(BootabilityCheck {
            item: format!("Boot PNG Asset ({sprite})"),
            path: sprite.to_string(),
            passed: ok,
            detail: if ok {
                "valid PNG signature".to_string()
            } else {
                "missing or invalid PNG".to_string()
            },
        });
    }

    // Verify signed ce-install-plan.json + Ed25519 sovereign identity + ce-cap/v1
    let plan_path = target_root.join("etc/ce-os/ce-install-plan.json");
    let id_dir = target_root.join("etc/ce-os/identity");
    let crypto_res = (|| -> Result<String> {
        let loaded_id = SovereignIdentity::load_from_dir(&id_dir)?;
        let raw_plan = fs::read_to_string(&plan_path)?;
        let parsed_plan: InstallPlan = serde_json::from_str(&raw_plan)?;
        parsed_plan.verify_integrity(&[loaded_id.public_key_hex.clone()])?;
        Ok(format!(
            "Ed25519 manifest + ce-cap/v1 verified for {}",
            loaded_id.node_id
        ))
    })();
    checks.push(BootabilityCheck {
        item: "Sovereign Ed25519 Identity & Signed Manifest".to_string(),
        path: "etc/ce-os/ce-install-plan.json".to_string(),
        passed: crypto_res.is_ok(),
        detail: match crypto_res {
            Ok(msg) => msg,
            Err(e) => format!("verification failed: {e}"),
        },
    });

    // Verify systemd linger exists for profile username
    let linger_ok = fs::read_dir(target_root.join("var/lib/systemd/linger"))
        .map(|mut d| d.next().is_some())
        .unwrap_or(false);
    checks.push(BootabilityCheck {
        item: "Systemd User Linger".to_string(),
        path: "var/lib/systemd/linger".to_string(),
        passed: linger_ok,
        detail: if linger_ok {
            "linger marker present".to_string()
        } else {
            "missing linger marker".to_string()
        },
    });

    let bootable = checks.iter().all(|c| c.passed);
    Ok(BootabilityReport {
        target_root: target_root.to_path_buf(),
        bootable,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disk::sample_lab_inventory;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("ce-installer-test-{label}-{nanos}"));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn end_to_end_dry_run_install_and_bootability_and_sha256_tamper_rejection() {
        let work = unique_tmp_dir("e2e");
        let layer_path = work.join("ce-os-base.squashfs");
        let layer_bytes = b"hsqs-ce-os-real-test-squashfs-layer-payload-0123456789";
        fs::write(&layer_path, layer_bytes).unwrap();
        let (good_sha, good_len) = sha256_file(&layer_path).unwrap();

        let inv = sample_lab_inventory();
        let identity = SovereignIdentity::generate();

        let req = InstallRequest {
            target_disk: "/dev/nvme0n1".to_string(),
            consent_token: "ERASE-NVME0N1".to_string(),
            firmware: FirmwareMode::Uefi,
            skin_id: "shop-host".to_string(),
            role: DeviceRole::ShopSchoolCluster,
            username: "ce-os".to_string(),
            mesh_name: "moms-shop-rack-01".to_string(),
            wifi: Some(WifiConfig {
                ssid: "ShopMesh5G".to_string(),
                psk: "nairobi-2026".to_string(),
                hidden: false,
                metered: false,
            }),
            ceilings: OwnerCeilings::default(),
            builder_kit: BuilderKitConfig::enabled_for("moms-shop-rack-01"),
            squashfs_layers: vec![SquashFsLayer {
                name: "ce-os-base".to_string(),
                path: layer_path.clone(),
                expected_sha256: good_sha.clone(),
                size_bytes: good_len,
            }],
            owner_org_pk_hex: None,
            build_server: crate::network::build_server_profile(""),
        };

        let plan = InstallPlan::build_signed(&req, &inv, &identity, None).unwrap();
        let target_root = work.join("target-rootfs");

        let report = execute_install(&plan, &identity, ExecutionMode::DryRun, &target_root, None)
            .expect("dry-run install should succeed");
        assert!(report.bootability.bootable);
        assert!(target_root.join("usr/local/bin/ce-publish").exists());
        assert!(target_root
            .join("etc/NetworkManager/system-connections/shopmesh5g.nmconnection")
            .exists());

        // Tamper with SquashFS layer -> must fail BEFORE touching disk!
        fs::write(&layer_path, b"corrupted-payload").unwrap();
        let target_root2 = work.join("target-rootfs-2");
        let err = execute_install(&plan, &identity, ExecutionMode::DryRun, &target_root2, None)
            .unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"));
        assert!(!target_root2.exists());

        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn root_install_cap_is_ten_years_and_survives_cmos_0271_clock_heal() {
        let min_sane = 1_767_225_600u64; // 2026-01-01
        let ten_years = 10 * 365 * 86_400u64;
        // Dead CMOS battery (1970-01-01 + 60s): expires_at must still be 2036 after NTP heals!
        let ttl_1970 = cmos_safe_ttl(60, ten_years, min_sane);
        assert!(60 + ttl_1970 >= min_sane + ten_years);
        // Normal 2026 clock: expires_at is now + 10 years
        let ttl_2026 = cmos_safe_ttl(min_sane + 1000, ten_years, min_sane);
        assert_eq!(ttl_2026, ten_years);

        // Verify fstab rendering includes UUIDs for root + EFI
        let uefi_fstab = render_fstab("1111-2222", Some("AAAA-BBBB"));
        assert!(uefi_fstab.contains("UUID=1111-2222 / ext4"));
        assert!(uefi_fstab.contains("UUID=AAAA-BBBB /boot/efi vfat"));
        let bios_fstab = render_fstab("3333-4444", None);
        assert!(bios_fstab.contains("UUID=3333-4444 / ext4"));
        assert!(!bios_fstab.contains("/boot/efi"));
    }

    #[test]
    fn atomic_write_durable_replaces_file_with_exact_mode_and_no_leftover_tmp() {
        let dir = std::env::temp_dir().join(format!(
            "ce-inst-atomic-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let p = dir.join("etc/ce-os/secret.conf");
        atomic_write_durable(&p, b"first-value\n", Some(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "first-value\n");
        atomic_write_durable(&p, b"second-value\n", Some(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "second-value\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let parent = p.parent().unwrap();
        let leftovers: Vec<_> = fs::read_dir(parent)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "expected no leftover tmp files, found {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
