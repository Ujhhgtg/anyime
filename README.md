# anyime

a simple chinese pinyin ime

currently contains with a pure-rust reimplementation of wetype because why the fuck do [you](https://github.com/panxuc/fcitx5-wetypex) waste your tokens in creating a compatibility layer rather then RE and reimplementing the whole thing

more input methods and engines will be added in the near future, therefore this is called `any`ime

## features

- rust daemon & c++23 fcitx5 frontend

- wetype engine parsing official dictionaries & models directly from the android apk

- optional wetype cloud candidates

## installing

### arch linux

```bash
makepkg -si
```

### import wetype assets

feed it a wetype android apk (or an unpacked `assets/config/beta` directory):

```bash
anyime-import-wetype /path/to/wetype.apk
```

restart fcitx5 and add **WeType Pinyin** in `fcitx5-configtool`. the addon auto-starts `anyime-daemon`, or if you want it managed by systemd:

```bash
systemctl --user enable --now anyime.service
```

## building

### prepare

```bash
yay -S fcitx5 fcitx5-configtool openssl nlohmann-json pkgconf clang lld llvm lito rust
```

### compile

```bash
cargo build --locked --release
lito build --locked --profile release
```

### test

```bash
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings

# end-to-end fcitx5 smoke test (needs uv, python-dbus, python-gobject)
tests/fcitx5-smoke.sh /path/to/wetype.apk
# include live wetype cloud check
ANYIME_TEST_LIVE_CLOUD=1 tests/fcitx5-smoke.sh /path/to/wetype.apk
```

## configuration

everything is configurable from `fcitx5-configtool` or `$XDG_CONFIG_HOME/anyime/config.toml`:

- toggle chinese / english: `Shift_L` / `Shift_R` (tap)

- toggle simplified / traditional: `Control+Shift+F`

- toggle full / half width: `Shift+space`

- toggle chinese / english punctuation: `Control+period`

- prev / next page: `Page_Up` / `-` and `Page_Down` / `=`

- prev / next candidate: `Up` / `Shift+Tab` and `Down` / `Tab`

- select candidate: `Space` or `1-9` / `0` (follows `page_size`, default `5`)

paths:

- config: `$XDG_CONFIG_HOME/anyime/config.toml`

- wetype assets: `$XDG_DATA_HOME/anyime/engines/wetype`

- learned history: `$XDG_STATE_HOME/anyime/history.json`

## supported platforms

- linux, however code is platform-agnostic, should be portable (and will be ported!) to any platform

## credits

anyime is built with [lito](https://github.com/litocpp/lito) (pls star it)

## license

mit
