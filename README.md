# `gemini-rs`

Cliente desktop e launcher **100% Rust** para o **Google Gemini** (`https://gemini.google.com/app`) com detecção automática de hardware, perfis calibrados, instância única via socket Unix, bandeja do sistema (`ksni`), atalho global Wayland (`ashpd`), autostart XDG e portabilidade **baseline x86_64** (zero instruções AVX-512 — roda de Atom x5-Z8500 até Ryzen 9 9950X).

> **Aviso de transparência:** este é um cliente independente de terceiros (não oficial do Google). Ele não redistribui o `app.asar` proprietário do Google, não inclui Node.js nem Electron e não coleta telemetria.

---

## Recursos

- **Backend 1 (`chromium`, padrão):** abre o navegador do sistema (`google-chrome-stable`, `google-chrome`, `chromium`, `microsoft-edge-stable`, `brave-browser`) em modo `--app=https://gemini.google.com/app`, recebendo atualizações de segurança direto do navegador.
  - `--profile dedicated` *(padrão)*: isola `--user-data-dir`, aplica flags de memória/raster conforme o hardware e habilita `--cdp-pipe` (opt-in).
  - `--profile shared`: reutiliza o perfil padrão do navegador sem falsas promessas (não injeta flags descartadas pelo singleton nem `--remote-debugging-pipe` bloqueado pelo Chrome 136+).
- **Backend 3 (`cef`, opcional via `--features cef`):** integração com `tauri-apps/cef-rs` (`cef 158.1`), mantendo janela isolada, User-Agent Chromium padrão e *close-to-tray* real (`WindowDelegate::can_close`).
- **Sondagem de Hardware (`--probe`):** lê `/proc/meminfo`, limites cgroup v2 (`memory.max`, `cpu.max`), `/proc/pressure/memory` (PSI), GPU/VRAM DRM + `/proc/driver/nvidia/gpus/*/information`, sessão Wayland/X11 e classifica automaticamente entre `Poor`, `Normal` e `High`.
- **Segurança em tempo de compilação:** `#![forbid(unsafe_code)]` em todos os 7 crates puros (todo FFI fica isolado em `crates/backend-cef`), proibição estrita de `--no-sandbox`, `--enable-unsafe-webgpu` e `--remote-debugging-port`, e gate de CI rejeitando binários com AVX-512.

---

## Instalação Rápida (Releases no GitHub)

Baixe o pacote da sua distro na [página de Releases](https://github.com/JoaoZaokk/gemini-rs/releases):

### Arch Linux / CachyOS
```bash
curl -fLO https://github.com/JoaoZaokk/gemini-rs/releases/download/v0.1.0/gemini-rs-0.1.0-1-x86_64.pkg.tar.zst
sudo pacman -U gemini-rs-0.1.0-1-x86_64.pkg.tar.zst
```

### Fedora
```bash
curl -fLO https://github.com/JoaoZaokk/gemini-rs/releases/download/v0.1.0/gemini-rs-0.1.0-1.x86_64.rpm
sudo dnf install ./gemini-rs-0.1.0-1.x86_64.rpm
```

### Ubuntu / Debian
```bash
curl -fLO https://github.com/JoaoZaokk/gemini-rs/releases/download/v0.1.0/gemini-rs_0.1.0_amd64.deb
sudo apt install ./gemini-rs_0.1.0_amd64.deb
```

### AppImage (qualquer distro x86_64)
```bash
curl -fLO https://github.com/JoaoZaokk/gemini-rs/releases/download/v0.1.0/gemini-rs-0.1.0-x86_64.AppImage
chmod +x gemini-rs-0.1.0-x86_64.AppImage
./gemini-rs-0.1.0-x86_64.AppImage
```

---

## Uso da CLI

```bash
# Inspecionar hardware detectado, tier e navegadores encontrados
gemini-rs --probe --json

# Simular comando, flags e capacidades reais sem abrir o navegador
gemini-rs --dry-run --json --backend chromium --profile dedicated

# Gerenciar autostart XDG (~/.config/autostart/gemini-rs.desktop, modo 0600)
gemini-rs --autostart enable
gemini-rs --autostart status
gemini-rs --autostart disable

# Abrir o app (instância única automática)
gemini-rs

# Controlar instância ativa via Unix socket IPC
gemini-rs --ctl status
gemini-rs --ctl quit
```

---

## Compilando do Fonte

```bash
git clone https://github.com/JoaoZaokk/gemini-rs.git
cd gemini-rs
RUSTFLAGS="-C target-cpu=x86-64" cargo build --release --locked
bash ci/gate-isa.sh target/release/gemini-rs
```

### Compilar com suporte opcional ao CEF (`--features cef`)
```bash
cargo run -p backend-cef --features cef-download --bin gemini-rs-fetch-cef
export CEF_PATH="$HOME/.cache/gemini-rs-cef"
RUSTFLAGS="-C target-cpu=x86-64" cargo build --release --features cef --locked
```

---

## Documentação Técnica
- [SPEC.md](SPEC.md) — Especificação completa v2.0 (contratos, hardware probe, perfis, segurança).
- [COMPARISON.md](COMPARISON.md) — Comparativo medido (Hydrogen Team vs MiMo 2.6 Pro) + diagnóstico de performance no OpenCode/Triss.
