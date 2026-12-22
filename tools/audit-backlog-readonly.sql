-- Diagnostik agregat READ ONLY. Jalankan pada database Khanza yang benar.
-- Tidak POST ke API dan tidak mengubah tabel. Belum dieksekusi pada database RS.
-- SET di bawah hanya variabel sesi; beberapa hitungan dapat saling tumpang tindih.
-- Gunakan akun SELECT. Server dapat memakai timezone lain: ganti @sampai sesuai tanggal WIB.
SET @sampai = CURDATE();
SET @dari = DATE_SUB(@sampai, INTERVAL 6 DAY);

-- 1. Kunjungan per poli tanpa mapping Location, dalam window tujuh hari.
SELECT rp.kd_poli, pl.nm_poli, COUNT(*) AS kunjungan_tanpa_location
FROM reg_periksa rp
LEFT JOIN poliklinik pl ON pl.kd_poli=rp.kd_poli
WHERE rp.stts<>'Batal' AND rp.tgl_registrasi BETWEEN @dari AND @sampai
AND NOT EXISTS (SELECT 1 FROM satu_sehat_mapping_lokasi_ralan m
                WHERE m.kd_poli=rp.kd_poli AND TRIM(COALESCE(m.id_lokasi_satusehat,''))<>'')
GROUP BY rp.kd_poli,pl.nm_poli;

-- 2. Diagnosa sudah diinput tetapi BELUM memiliki ID Condition yang cocok.
SELECT rp.status_lanjut, COUNT(*) AS kunjungan_tanpa_condition_tercatat
FROM reg_periksa rp
WHERE rp.stts<>'Batal' AND rp.status_bayar='Sudah Bayar'
AND rp.tgl_registrasi BETWEEN @dari AND @sampai
AND EXISTS (SELECT 1 FROM diagnosa_pasien d WHERE d.no_rawat=rp.no_rawat)
AND NOT EXISTS (SELECT 1 FROM diagnosa_pasien d JOIN satu_sehat_condition s
 ON s.no_rawat=d.no_rawat AND s.kd_penyakit=d.kd_penyakit AND s.status=d.status
 WHERE d.no_rawat=rp.no_rawat AND TRIM(COALESCE(s.id_condition,''))<>'')
GROUP BY rp.status_lanjut;

-- 3. Ranap keluar dalam periode, tetapi tanggal registrasi di luar window otomatis.
-- Ini kandidat untuk diperiksa, BUKAN bukti Encounter remote masih belum finished.
SELECT COUNT(*) AS ranap_lama_baru_pulang_perlu_direkonsiliasi
FROM reg_periksa rp
WHERE rp.stts<>'Batal' AND rp.status_lanjut='Ranap' AND rp.status_bayar='Sudah Bayar'
AND rp.tgl_registrasi < @dari
AND EXISTS (SELECT 1 FROM kamar_inap k WHERE k.no_rawat=rp.no_rawat
 AND k.stts_pulang NOT IN ('-','Pindah Kamar') AND k.tgl_keluar BETWEEN @dari AND @sampai)
AND EXISTS (SELECT 1 FROM satu_sehat_encounter e WHERE e.no_rawat=rp.no_rawat
 AND TRIM(COALESCE(e.id_encounter,''))<>'');

-- 4. Mapping radiologi tidak lengkap: satu baris per jenis pemeriksaan.
SELECT j.kd_jenis_prw,j.nm_perawatan,
 CASE WHEN m.kd_jenis_prw IS NULL THEN 'TIDAK_ADA_BARIS'
 WHEN TRIM(COALESCE(m.code,''))='' OR TRIM(COALESCE(m.system,''))='' THEN 'LOINC_BELUM_LENGKAP'
 WHEN TRIM(COALESCE(m.sampel_code,''))='' OR TRIM(COALESCE(m.sampel_system,''))='' THEN 'SAMPEL_BELUM_LENGKAP'
 ELSE 'MAPPING_TERISI_BELUM_VALIDASI_KLINIS' END AS temuan
FROM jns_perawatan_radiologi j
LEFT JOIN satu_sehat_mapping_radiologi m ON m.kd_jenis_prw=j.kd_jenis_prw
WHERE EXISTS (SELECT 1 FROM permintaan_pemeriksaan_radiologi ppr
 JOIN permintaan_radiologi pr ON pr.noorder=ppr.noorder
 WHERE ppr.kd_jenis_prw=j.kd_jenis_prw AND pr.tgl_permintaan BETWEEN @dari AND @sampai);

-- 5. Order pemeriksaan tanpa ServiceRequest ID tersimpan; hitungan bukan jumlah pasien unik.
SELECT COUNT(*) AS item_order_tanpa_service_request
FROM permintaan_radiologi pr
JOIN permintaan_pemeriksaan_radiologi ppr ON ppr.noorder=pr.noorder
WHERE pr.tgl_permintaan BETWEEN @dari AND @sampai
AND NOT EXISTS (SELECT 1 FROM satu_sehat_servicerequest_radiologi s
 WHERE s.noorder=ppr.noorder AND s.kd_jenis_prw=ppr.kd_jenis_prw
 AND TRIM(COALESCE(s.id_servicerequest,''))<>'');

-- 6. Kolisi ACSN hasil rumus yang dipakai Rust dan C#.
SELECT CONCAT(REPLACE(ppr.noorder,'PR',''),ppr.kd_jenis_prw) AS acsn, COUNT(*) AS pasangan_order
FROM permintaan_pemeriksaan_radiologi ppr
JOIN permintaan_radiologi pr ON pr.noorder=ppr.noorder
WHERE pr.tgl_permintaan BETWEEN @dari AND @sampai
GROUP BY CONCAT(REPLACE(ppr.noorder,'PR',''),ppr.kd_jenis_prw)
HAVING COUNT(*)>1;
