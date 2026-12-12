# DSweep

DSweep la ung dung don dep dung luong cho Linux, viet bang Rust va chay native
tren Wayland, kem X11 fallback.

## Chuc nang

- Quet thu muc de tim file an, file log, cache va file dung luong lon.
- Sap xep ket qua theo dung luong, tim kiem va loc theo nhom.
- Chon quet mot luong hoac da luong bang checkbox rieng truoc khi quet.
- Phat hien HDD va hoi nguoi dung co muon quet cac mount HDD hay khong.
- Chon nhieu file va chuyen vao Trash thay vi xoa vinh vien.
- Bo qua symbolic link, thu muc Trash va cac filesystem ao nguy hiem khi quet `/`.
- Hien thi loi quyen truy cap thay vi dung toan bo qua trinh quet.

## An toan

DSweep khong can chay bang `sudo`. Nen xem ky duong dan truoc khi dua file vao
Trash. File he thong va file cua tai khoan khac van bi gioi han boi quyen Linux.

## Che do quet

Truoc khi bat dau, checkbox che do luong cho phep chon quet mot luong hoac da
luong. Lua chon nay doc lap voi quyet dinh quet HDD.

Khi phat hien mount HDD trong pham vi quet, DSweep se liet ke chung va hoi co
dua cac mount do vao ket qua hay khong:

- Chon quet HDD: HDD duoc quet bang che do luong da chon.
- Bo qua HDD: mount HDD do bi loai khoi qua trinh quet.
- Neu thu muc goc da chon nam tren HDD va nguoi dung bo qua HDD, lan quet bi huy.

## Yeu cau build

- Rust stable va Cargo.
- Linux amd64 voi glibc 2.35 tro len (Ubuntu 22.04+ hoac Debian 12+).
- Cac thu vien phat trien Wayland/X11/OpenGL.

Ubuntu/Debian:

```bash
sudo apt install build-essential pkg-config libwayland-dev libxkbcommon-dev \
  libx11-dev libxcb1-dev libgl1-mesa-dev
```

## Build va kiem thu

```bash
cargo test
cargo run --release
```

## Su dung

1. Nhap thu muc can quet hoac dung thu muc home mac dinh.
2. Chon checkbox quet mot luong/da luong.
3. Bat dau quet va xac nhan cac mount HDD neu DSweep phat hien chung.
4. Loc ket qua theo file an, log, cache hoac file lon.
5. Danh dau cac file da kiem tra va chuyen chung vao Trash.

## Tao goi `.deb`

Can co `dpkg-deb`, sau do chay:

```bash
./scripts/build-deb.sh
```

Goi cai dat duoc tao tai `dist/dsweep_0.2.0_amd64.deb`.

## Cai dat

```bash
sudo apt install ./dist/dsweep_0.2.0_amd64.deb
```

Mo **DSweep** tu menu ung dung hoac chay:

```bash
dsweep
```

Go cai dat:

```bash
sudo apt remove dsweep
```
