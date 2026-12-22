//! Mapping Location yang sudah terdaftar; tidak membuat resource atau menebak nama poli.
use crate::{
    config::{Config, SATU},
    database,
    satusehat::Api,
};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path};

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
}

fn validate(location: &Value, system: &str, identifier: &str) -> Result<(String, String)> {
    ensure!(
        location["resourceType"] == "Location" && location["status"] == "active",
        "Location bukan lokasi aktif"
    );
    let id = location["id"]
        .as_str()
        .filter(|id| safe_id(id))
        .context("ID Location tidak valid")?;
    ensure!(
        location["identifier"].as_array().is_some_and(|ids| ids
            .iter()
            .any(|i| i["system"] == system && i["value"] == identifier)),
        "Identifier Location tidak cocok"
    );
    let manager = location
        .pointer("/managingOrganization/reference")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("Organization/"))
        .filter(|id| safe_id(id))
        .context("Organisasi Location tidak valid")?;
    Ok((id.into(), manager.into()))
}

fn organization_matches(api: &mut Api, manager: &str, org: &str) -> Result<bool> {
    organization_matches_with(manager, org, |path| api.request("GET", path, None))
}
fn organization_matches_with(
    manager: &str,
    org: &str,
    mut read: impl FnMut(&str) -> Result<(u16, Value)>,
) -> Result<bool> {
    let mut next = manager.to_owned();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..10 {
        if !seen.insert(next.clone()) {
            return Ok(false);
        }
        let (status, resource) = read(&format!("/Organization/{next}"))?;
        ensure!(
            status == 200,
            "Organisasi Location tidak bisa diverifikasi (HTTP {status})"
        );
        ensure!(
            resource["resourceType"] == "Organization"
                && resource["id"] == next
                && resource["active"] == true,
            "Organisasi tidak aktif atau ID tidak cocok"
        );
        if next == org {
            return Ok(true);
        }
        let Some(parent) = resource
            .pointer("/partOf/reference")
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("Organization/"))
            .filter(|id| safe_id(id))
        else {
            return Ok(false);
        };
        next = parent.into();
    }
    Ok(false)
}

const LAST_RUN: &str = "mapping-poli-tanggal.txt";

/// Belum ada mapping poli otomatis yang berhasil hari ini (WIB).
pub(super) fn due_today(folder: &Path) -> bool {
    let today = crate::schedule::now().date().to_string();
    fs::read_to_string(folder.join(LAST_RUN)).map_or(true, |d| d.trim() != today)
}

pub(super) fn mark_today(folder: &Path) -> Result<()> {
    fs::create_dir_all(folder)?;
    fs::write(
        folder.join(LAST_RUN),
        crate::schedule::now().date().to_string(),
    )?;
    Ok(())
}

pub(super) fn run(config: &Config, api: &mut Api, folder: &Path, save: bool) -> Result<()> {
    let org = config.get(SATU[4])?;
    ensure!(safe_id(&org), "ID organisasi tidak valid");
    let system = format!("http://sys-ids.kemkes.go.id/location/{org}");
    // Opsional: kd_poli -> kode identifier lokasi yang telah disahkan RS. Default kode poli.
    let aliases: HashMap<String, String> =
        match fs::read_to_string(folder.join("poli-location.json")) {
            Ok(text) => serde_json::from_str(&text)
                .context("poli-location.json harus object kode poli ke identifier lokasi")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e.into()),
        };
    let output = database::query(
        config,
        "SELECT HEX(p.kd_poli), HEX(COALESCE(m.id_organisasi_satusehat,'')) FROM poliklinik p LEFT JOIN satu_sehat_mapping_lokasi_ralan m ON m.kd_poli=p.kd_poli WHERE COALESCE(TRIM(m.id_lokasi_satusehat),'')='' ORDER BY p.kd_poli",
    )?;
    let mut added = 0;
    let mut waiting = 0;
    for row in output.lines().filter(|r| !r.is_empty()) {
        if crate::stopping() || api.auth_failed {
            break;
        }
        let cols = row.split('\t').collect::<Vec<_>>();
        ensure!(cols.len() == 2, "Query mapping poli tidak valid");
        let poli = database::from_hex(cols[0])?;
        let old_manager = database::from_hex(cols[1])?;
        let identifier = aliases.get(&poli).unwrap_or(&poli);
        ensure!(
            !identifier.trim().is_empty() && identifier.len() <= 128,
            "Identifier lokasi kosong/terlalu panjang"
        );
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("identifier", &format!("{system}|{identifier}"))
            .finish();
        let (status, bundle) = api.request("GET", &format!("/Location?{query}"), None)?;
        ensure!(status == 200, "Pencarian Location gagal (HTTP {status})");
        ensure!(
            bundle["resourceType"] == "Bundle",
            "Respons pencarian Location bukan Bundle; mapping dibatalkan"
        );
        let entries = bundle
            .get("entry")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let has_next = bundle
            .get("link")
            .and_then(Value::as_array)
            .is_some_and(|l| l.iter().any(|v| v["relation"] == "next"));
        if has_next || bundle["total"].as_u64().is_some_and(|n| n > 1) || entries.len() != 1 {
            waiting += 1;
            crate::logger::write(
                false,
                "mapping",
                format_args!(
                    "Poli {poli}: Location tidak ada, ganda atau hasil belum lengkap; perlu registrasi/rekonsiliasi."
                ),
            );
            continue;
        }
        let candidate = &entries[0]["resource"];
        let Ok((id, manager)) = validate(candidate, &system, identifier) else {
            waiting += 1;
            crate::logger::write(
                true,
                "mapping",
                format_args!("Poli {poli}: Location/identifier tidak valid; mapping dilewati."),
            );
            continue;
        };
        // Baca detail sebelum menyimpan, jangan percaya cuplikan pencarian saja.
        let (status, detail) = api.request("GET", &format!("/Location/{id}"), None)?;
        if status != 200
            || validate(&detail, &system, identifier).ok() != Some((id.clone(), manager.clone()))
            || (!old_manager.is_empty() && old_manager != manager)
            || !organization_matches(api, &manager, &org)?
        {
            waiting += 1;
            crate::logger::write(
                true,
                "mapping",
                format_args!("Poli {poli}: konflik organisasi/detail Location; dilewati."),
            );
            continue;
        }
        let local = database::query(
            config,
            &format!(
                "SELECT COUNT(*) FROM satu_sehat_mapping_departemen WHERE id_organisasi_satusehat={}",
                database::text(&manager)
            ),
        )?;
        if local.trim() != "1" {
            waiting += 1;
            crate::logger::write(
                false,
                "mapping",
                format_args!(
                    "Poli {poli}: mapping departemen organisasi belum ada di Khanza; perlu diisi dahulu."
                ),
            );
            continue;
        }
        if save {
            let p = database::text(&poli);
            let m = database::text(&manager);
            let l = database::text(&id);
            // Nilai sebelum perubahan untuk bukti dan pemulihan.
            let before = database::query(
                config,
                &format!(
                    "SELECT HEX(COALESCE(id_organisasi_satusehat,'')),HEX(COALESCE(id_lokasi_satusehat,'')) FROM satu_sehat_mapping_lokasi_ralan WHERE kd_poli={p}"
                ),
            )?;
            let before = before.lines().find(|l| !l.is_empty()).map(|line| {
                let mut cols = line.split('\t').map(|c| database::from_hex(c).unwrap_or_default());
                serde_json::json!({"Organization":cols.next().unwrap_or_default(),"Location":cols.next().unwrap_or_default()})
            });
            database::execute(
                config,
                &format!(
                    "INSERT IGNORE INTO satu_sehat_mapping_lokasi_ralan(kd_poli,id_organisasi_satusehat,id_lokasi_satusehat,longitude,latitude,altittude) VALUES({p},{m},{l},'','',''); UPDATE satu_sehat_mapping_lokasi_ralan SET id_organisasi_satusehat={m},id_lokasi_satusehat={l} WHERE kd_poli={p} AND COALESCE(TRIM(id_lokasi_satusehat),'')='' AND (COALESCE(id_organisasi_satusehat,'')='' OR id_organisasi_satusehat={m});"
                ),
            )?;
            let found = database::query(
                config,
                &format!(
                    "SELECT HEX(COALESCE(id_lokasi_satusehat,'')) FROM satu_sehat_mapping_lokasi_ralan WHERE kd_poli={p}"
                ),
            )?;
            if database::from_hex(found.trim())? != id {
                waiting += 1;
                crate::logger::write(
                    true,
                    "mapping",
                    format_args!(
                        "Poli {poli}: mapping tidak tersimpan (Location mungkin sudah dipakai poli lain)."
                    ),
                );
                continue;
            }
            added += 1;
            // Tidak mengandung nama pasien atau kredensial; append audit operasional.
            fs::create_dir_all(folder)?;
            use std::io::Write;
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join("riwayat-mapping-poli.jsonl"))?;
            writeln!(
                file,
                "{}",
                serde_json::json!({"Time":chrono::Utc::now().to_rfc3339(),"Poli":poli,"Location":id,"Organization":manager,"Status":"TERVERIFIKASI","Aksi":if before.is_some() {"UPDATE"} else {"INSERT"},"Sebelum":before})
            )?;
            file.sync_data()?;
        }
        crate::logger::write(
            false,
            "mapping",
            format_args!("Poli {poli}: Location {id} terverifikasi (simpan={save})."),
        );
    }
    crate::logger::write(
        false,
        "mapping",
        format_args!("Mapping poli: {added} tersimpan, {waiting} menunggu/konflik."),
    );
    ensure!(!api.auth_failed, "Autentikasi mapping poli gagal");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rejects_other_identifier_inactive_and_missing_org() {
        let mut v = json!({"resourceType":"Location","id":"loc-1","status":"active","identifier":[{"system":"sys","value":"INT"}],"managingOrganization":{"reference":"Organization/org-1"}});
        assert_eq!(
            validate(&v, "sys", "INT").unwrap(),
            ("loc-1".into(), "org-1".into())
        );
        assert!(validate(&v, "other", "INT").is_err());
        assert!(validate(&v, "sys", "BEDAH").is_err());
        v["status"] = json!("inactive");
        assert!(validate(&v, "sys", "INT").is_err());
        v["status"] = json!("active");
        v["managingOrganization"] = Value::Null;
        assert!(validate(&v, "sys", "INT").is_err());
    }
}

#[cfg(test)]
mod organization_regression_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_verified_active_department_belonging_to_root() {
        let ok=organization_matches_with("dept","root",|path|Ok((200,if path=="/Organization/dept" { json!({"resourceType":"Organization","id":"dept","active":true,"partOf":{"reference":"Organization/root"}}) }else{ json!({"resourceType":"Organization","id":"root","active":true}) }))).unwrap();
        assert!(ok);
    }
    #[test]
    fn rejects_another_hospital_and_cycles() {
        assert!(
            !organization_matches_with("dept", "root", |_| Ok((
                200,
                json!({"resourceType":"Organization","id":"dept","active":true})
            )))
            .unwrap()
        );
        assert!(!organization_matches_with("dept","root",|_|Ok((200,json!({"resourceType":"Organization","id":"dept","active":true,"partOf":{"reference":"Organization/dept"}})))).unwrap());
    }
    #[test]
    fn inactive_org_or_bad_read_is_not_saved() {
        assert!(
            organization_matches_with("root", "root", |_| Ok((
                200,
                json!({"resourceType":"Organization","id":"root","active":false})
            )))
            .is_err()
        );
        assert!(organization_matches_with("root", "root", |_| Ok((404, json!({})))).is_err());
    }
}
