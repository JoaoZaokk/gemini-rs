# SPEC v2.0: `gemini-rs` — Cliente Desktop 100% Rust para Google Gemini

**Versão:** 2.0 (2026-12-08)  
**Estado:** Especificação executável para implementação e validação E2E  
**Escopo deste repositório:** Implementação 100% Rust (Opções 1 + 3: Backend 1 `chromium_app` com `--app=` + Backend 3 `cef` via `tauri-apps/cef-rs` atrás da feature `cef`), com detecção de hardware, perfis calibrados, integração desktop Linux e portabilidade de baseline x86_64/aarch64.

---

## 0. Princípios e Restrições Obrigatórias

1. **100% Rust:** Sem Node.js, sem Electron, sem `app.asar` proprietário do Google.
2. **Memória segura:** `#![forbid(unsafe_code)]` é obrigatório em **todos** os crates puros (`core-types`, `config`, `probe`, `tier`, `backend-chromium`, `os-linux`, `gemini-rs`). Todo código `unsafe`/FFI deve ficar estritamente isolado dentro de `crates/backend-cef`.
3. **Portabilidade universal de CPU (Zero `target-cpu=native`):**
   - Nunca configurar `target-cpu=native` em `.cargo/config.toml` ou `Cargo.toml`.
   - Compilar para o baseline `x86_64-unknown-linux-gnu` (funciona de Atom x5-Z8500 sem AVX/AVX2 até Ryzen 9 9950X).
   - Gate obrigatório (`ci/gate-isa.sh`): `objdump -d target/release/gemini-rs` deve conter **0 instruções AVX-512** (`zmm`, `%k[0-7]`, `vpternlog`). Qualquer uso eventual de AVX2 em código próprio deve usar despacho em runtime (`is_x86_feature_detected!("avx2")` + fallback escalar).
4. **Segurança e Privacidade:**
   - **Proibido** passar `--no-sandbox`, `--enable-unsafe-webgpu` ou `--remote-debugging-port` (TCP).
   - Zero telemetria, zero log de conteúdo de usuário, zero redistribuição de código ou binários do Google.
   - Somente abre a URL oficial `https://gemini.google.com/app`.
5. **Honestidade técnica sobre capacidades:** Não prometer recursos impossíveis em `--app=` (ver contratos da Seção 3).

---

## 1. Estrutura do Workspace

```text
gemini-rs/
├── Cargo.toml                  # workspace + [profile.release]
├── .cargo/
│   └── config.toml             # baseline x86_64-unknown-linux-gnu (sem target-cpu=native)
├── SPEC.md
├── ci/
│   ├── gate-isa.sh             # gate AVX-512 + contagem ymm
│   └── e2e.sh                  # bateria E2E isolada (temp XDG_* + xvfb-run + dbus-run-session)
└── crates/
    ├── core-types/             # Tipos compartilhados, IPC, Backend trait, CapabilityReport
    ├── config/                 # TOML ($XDG_CONFIG_HOME/gemini-rs/config.toml) + env + overrides CLI
    ├── probe/                  # Coleta real de hardware (/proc, /sys, cgroup, PSI, DRM, sessão) + parsers testáveis
    ├── tier/                   # classify(&HwInfo) -> (Tier, u8) + builder de flags por (Tier, ProfileMode)
    ├── backend-chromium/       # Backend 1: detecção de navegadores + lançamento honesto --app=
    ├── backend-cef/            # Backend 3: CEF 158.1 atrás de --features cef + fallback limpo sem feature
    ├── os-linux/               # Instância única (socket Unix), bandeja (ksni), atalho global (ashpd), autostart (.desktop)
    └── gemini-rs/              # Binário CLI final que orquestra tudo
```

### 1.1 Versões de Crates Fixadas (verificadas no crates.io em 2026-12-08)

| Crate | Versão | Uso |
|---|---|---|
| `clap` | `4.6` (`features = ["derive"]`) | CLI (`gemini-rs`) |
| `serde` | `1.0` (`features = ["derive"]`) | Serialização |
| `serde_json` | `1.0` | JSON `--probe --json`, `--dry-run --json`, IPC |
| `toml` | `1.2` | Arquivo de configuração |
| `directories` | `6.0` | XDG / dirs padrão |
| `which` | `8.0` | Descoberta de navegadores |
| `tokio` | `1.54` (`features = ["rt-multi-thread", "macros", "net", "io-util", "process", "signal", "sync", "time"]`) | IPC socket, supervisão, sinais |
| `ksni` | `0.3` | StatusNotifierItem (bandeja Linux) |
| `ashpd` | `0.14` | Portal XDG GlobalShortcuts (Wayland) |
| `cef` | `158.1` (opcional, feature `cef`) | `tauri-apps/cef-rs` em `backend-cef` |
| `download-cef` | `3.0` (opcional, feature `cef-download` ou bin/helper) | Download/extração do SDK CEF |

### 1.2 Perfil de Release (`Cargo.toml` raiz)

```toml
[profile.release]
opt-level = "s"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

---

## 2. Contrato de Hardware Probe e Classificação (`probe` + `tier`)

### 2.1 Coleta (`crates/probe`)
Sondar com parsers puros testáveis por fixtures (sem depender apenas de ler `/proc` real nos testes):
- **CPU SIMD:** `is_x86_feature_detected!("avx2")` em `x86_64`; `is_aarch64_feature_detected!("neon")` em `aarch64`.
- **Threads:** `std::thread::available_parallelism()`, limitado pelo teto de cgroup v2 `/sys/fs/cgroup/cpu.max` (quando existir quota/período).
- **RAM total / disponível (`ram_total_mib`):** `/proc/meminfo` (`MemTotal`), limitado por `/sys/fs/cgroup/memory.max` (se numérico menor que `MemTotal`).
- **VRAM / GPU:**
  - AMD: `/sys/class/drm/card*/device/mem_info_vram_total` (maior valor em MiB).
  - NVIDIA: `/proc/driver/nvidia/gpus/*/information` ou sysfs/NVML opcional se disponível, caso contrário detectar via `/sys/class/drm/card*/device/vendor` (`0x10de` = NVIDIA, `0x1002` = AMD, `0x8086` = Intel iGPU).
  - Intel iGPU (ou DRM sem `mem_info_vram_total`): `vram_mib = None`, `igpu = true`.
- **Pressão de memória (PSI):** `/proc/pressure/memory` → extrair `some avg10=<f32>` (`0.0` se ausente).
- **Sessão gráfica e energia:** `XDG_SESSION_TYPE`, `WAYLAND_DISPLAY`, `/sys/class/power_supply/*/online` (AC vs bateria, opcional informativo).

### 2.2 Função de Classificação (`crates/tier`)
Assinatura determinística: `pub fn classify(h: &HwInfo) -> (Tier, u8)`

```rust
// Pontuação 0..=100 (clamp)
let mut s: i32 = 0;
s += match h.ram_total_mib {
    0..=4096 => 0,
    4097..=8192 => 25,
    8193..=16384 => 40,
    _ => 50,
};
s += match h.threads {
    0..=2 => 0,
    3..=4 => 10,
    5..=8 => 20,
    _ => 25,
};
if h.simd_ok {
    s += 10;
}
s += match (h.vram_mib, h.igpu) {
    (Some(v), _) if v >= 4096 => 15,
    (Some(v), _) if v >= 1024 => 8,
    (_, true) => 5,
    _ => 0,
};
if h.mem_psi_avg10 > 10.0 {
    s -= 15;
}
let score = s.clamp(0, 100) as u8;
let tier = match score {
    0..=29 => Tier::Poor,
    30..=64 => Tier::Normal,
    _ => Tier::High,
};
```

### 2.3 Casos de Calibração Obrigatórios (Testes Unitários)
1. **Atom x5-Z8500:** `ram_total_mib: 3788, threads: 4, simd_ok: false, vram_mib: None, igpu: true, mem_psi_avg10: 0.0` → `(Tier::Poor, 15)`
2. **i5-6287U:** `ram_total_mib: 7987, threads: 4, simd_ok: true, vram_mib: None, igpu: true, mem_psi_avg10: 0.0` → `(Tier::Normal, 50)`
3. **Desktop parrudo:** `ram_total_mib: 32768, threads: 16, simd_ok: true, vram_mib: Some(8192), igpu: false, mem_psi_avg10: 0.0` → `(Tier::High, 100)`
4. **Pressão PSI alta:**
   - `ram_total_mib: 8192, threads: 4, simd_ok: true, vram_mib: None, igpu: true, mem_psi_avg10: 25.0` → `(Tier::Normal, 35)`
   - `ram_total_mib: 4096, threads: 4, simd_ok: true, vram_mib: None, igpu: true, mem_psi_avg10: 25.0` → `(Tier::Poor, 10)`

---

## 3. Contratos dos Backends (Opções 1 + 3)

### 3.1 Backend 1: `backend-chromium` (`--app=`)

#### Descoberta de navegador
Ordem de prioridade (respeitando `--browser <path>` ou `GEMINI_BROWSER_BIN` primeiro):
1. `google-chrome-stable`
2. `google-chrome`
3. `chromium`
4. `chromium-browser`
5. `microsoft-edge-stable`
6. `microsoft-edge`
7. `brave-browser`
(Busca via `which` no `PATH` + caminhos conhecidos em `/opt/google/chrome/chrome`, `/opt/microsoft/msedge/msedge`, `/opt/brave.com/brave/brave`, `/usr/bin/*`, `~/.local/bin/*`).

#### Contrato Honesto de Perfis (`shared` vs `dedicated`)
Por causa da arquitetura singleton do Chromium e do bloqueio de CDP no perfil padrão desde o Chrome 136+:

1. **Modo `shared`:**
   - Lança `<browser> --app=https://gemini.google.com/app` (+ `--class=gemini-rs` e `--ozone-platform=wayland|x11` quando aplicável) usando o perfil padrão do navegador.
   - **PROIBIDO** passar `--remote-debugging-pipe` em `shared`. Se `--cdp-pipe` for pedido com `--profile shared`, deve retornar erro explícito antes de lançar.
   - **NÃO** injetar flags de tuning de processo/memória (`--enable-low-end-device-mode`, `--renderer-process-limit`, `--num-raster-threads`, `--js-flags`, etc.) pois são silenciosamente descartadas se já houver janela do navegador aberta.
   - `CapabilityReport` deve declarar exatamente:
     - `close_to_tray: false`
     - `isolated_flags_effective: false`
     - `cdp_supported: false`
   - Deve incluir `warnings` claro explicando que o modo `shared` compartilha o processo/políticas do navegador e ignora flags de tier quando há instância aberta.

2. **Modo `dedicated` (padrão quando otimização por perfil ou isolamento é necessário):**
   - Passa `--user-data-dir=<XDG_DATA_HOME/gemini-rs/profile>` (ou `--profile-dir` configurado), `--app=https://gemini.google.com/app`, `--class=gemini-rs`, `--ozone-platform=wayland|x11`.
   - Aplica as flags por `Tier`:
     - **`Poor`:**
       - `--enable-low-end-device-mode`
       - `--process-per-site`
       - `--renderer-process-limit=2`
       - `--num-raster-threads=1`
       - `--force-gpu-mem-available-mb=256`
       - `--disable-background-networking`
       - `--disk-cache-size=134217728`
       - `--disable-smooth-scrolling`
       - `--disable-gpu-rasterization` **somente** se `vram_mib.is_some_and(|v| v < 1024)` (não usar `--disable-gpu` por padrão).
       - `--js-flags=--max-old-space-size=<N>` **somente** se configurado explicitamente via `--v8-max-old-space-mb` / `config.toml` (para não causar OOM `Aw, Snap!` em chats longos por padrão).
     - **`Normal`:**
       - `--num-raster-threads=2`
       - `--disable-background-networking`
       - `--disk-cache-size=268435456`
     - **`High`:**
       - Somente flags base (`--app`, `--user-data-dir`, `--class`, `--ozone-platform`).
   - `--cdp-pipe` é opt-in permitido **somente** em `dedicated` (adiciona `--remote-debugging-pipe`).
   - `CapabilityReport` declara:
     - `close_to_tray: false`
     - `isolated_flags_effective: true`
     - `cdp_supported: true`

3. **Invariante de Segurança:** Em nenhum cenário `backend-chromium` pode emitir `--no-sandbox`, `--enable-unsafe-webgpu` ou `--remote-debugging-port`.

---

### 3.2 Backend 3: `backend-cef` (feature `cef`)

1. **Compilação sem `--features cef` (padrão):**
   - `crates/backend-cef` compila com **zero** dependências C/C++ ou binários CEF.
   - Qualquer tentativa de lançar `BackendKind::Cef` retorna erro estruturado `BackendUnavailable` explicando como compilar com `--features cef` e apontar `CEF_PATH` (ou baixar o runtime com o helper).
   - No `--dry-run --backend cef` (mesmo sem a feature compilada), pode reportar o plano/diagnóstico ou erro estruturado claro de indisponibilidade, e no `--backend auto` cai automaticamente para `chromium` se disponível.
2. **Compilação com `--features cef`:**
   - Usa `cef = "158.1"` (`tauri-apps/cef-rs`).
   - Localiza o runtime via `CEF_PATH` (ou fallback `~/.cache/gemini-rs-cef`).
   - Inclui suporte `download-cef = "3.0"` (ex.: em `build.rs` ou subcomando/binário auxiliar `gemini-rs-fetch-cef` atrás de feature ou script documentado) sem quebrar o build padrão sem feature `cef`.
   - Implementa handlers reais do CEF (`App`, `BrowserProcessHandler`, `Client`, `LifeSpanHandler`) abrindo `https://gemini.google.com/app` com perfil persistente isolado (`$XDG_DATA_HOME/gemini-rs/cef-profile`), repassando flags Chromium seguras equivalentes ao `Tier` (sem `--no-sandbox`, sem `--enable-unsafe-webgpu`), User-Agent Chromium padrão compatível com OAuth Google, e interceptando `on_before_close` / fechamento para suportar `close_to_tray: true`, `SHOW`, `HIDE` e `QUIT` via canal de controle/IPC.
   - `CapabilityReport` para CEF declara: `close_to_tray: true`, `isolated_flags_effective: true`, `cdp_supported: false`.

---

## 4. Integração Linux (`os-linux`) e CLI (`gemini-rs`)

### 4.1 `os-linux`
- **Instância única + IPC:** Socket Unix em `$XDG_RUNTIME_DIR/gemini-rs/ipc.sock` (fallback `/tmp/gemini-rs-<uid>/ipc.sock` se `XDG_RUNTIME_DIR` não existir).
  - Protocolo linha JSON (`IpcCommand`: `Show`, `Hide`, `Status`, `Quit`; `IpcResponse`: `{ ok, status, pid, backend, tier, message }`).
  - Se o socket responder na inicialização, envia `Show` e sai com código `0` sem abrir segunda instância. Se houver socket órfão (conexão recusada), remove e assume o lock.
  - Limpa o socket ao encerrar normalmente, em `QUIT`, `SIGINT` e `SIGTERM`.
- **Bandeja (`ksni`):** Ícone + menu (`Show`, `Hide`, `Quit`). Se não houver `StatusNotifierWatcher` no D-Bus da sessão (ex.: `xvfb-run` mínimo), loga aviso e continua sem falhar (**degradação graciosa**).
- **Atalho global (`ashpd`):** Registra atalho (padrão `Ctrl+Alt+G`) via portal `GlobalShortcuts` quando em Wayland com portal disponível. Se o portal não existir ou recusar, loga aviso e continua sem falhar (**degradação graciosa**).
- **Autostart XDG:** Cria/remove/consulta `$XDG_CONFIG_HOME/autostart/gemini-rs.desktop` com escrita atômica (`temp` + rename) e permissão `0600`.

### 4.2 Contrato Exato da CLI (`gemini-rs`)

1. `gemini-rs --probe [--json]`
   - Sonda o hardware, classifica `Tier`, lista navegadores encontrados e capacidades; imprime texto ou JSON válido e sai `0`.
2. `gemini-rs --dry-run [--json] [--backend auto|chromium|cef] [--profile shared|dedicated] [--tier auto|poor|normal|high] [--browser <path>] [--cdp-pipe] [--v8-max-old-space-mb <N>]`
   - Resolve backend, tier, comando completo, argumentos, `CapabilityReport` e `warnings` **sem** iniciar o navegador; imprime e sai `0` (ou sai `!= 0` com mensagem clara em combinação inválida como `--profile shared --cdp-pipe`).
3. `gemini-rs --autostart <enable|disable|status>`
   - Gerencia `$XDG_CONFIG_HOME/autostart/gemini-rs.desktop` e sai `0`.
4. `gemini-rs --ctl <show|hide|status|quit>`
   - Conecta ao `ipc.sock` da instância ativa, envia o comando e imprime a resposta; sai `0` em sucesso e `!= 0` se não houver instância ativa.
5. `gemini-rs [flags de execução] [--no-tray] [--no-hotkey]`
   - Aplica instância única; lança backend; supervisiona processo filho / loop; responde IPC (`status`, `show`, `hide`, `quit`) e sinais.

---

## 5. Critérios de Aceitação E2E (Bateria `T0..T7`)

Toda implementação será validada independentemente contra:
- **T0:** `cargo test --workspace` (incluindo os 4 casos de calibração + parsers + flags proibidas + config + IPC) + `RUSTFLAGS="" cargo build --release` + auditoria de `#![forbid(unsafe_code)]`.
- **T1:** `ci/gate-isa.sh` — **0** instruções AVX-512 no binário release (`zmm|%k[0-7]|vpternlog`).
- **T2:** `./target/release/gemini-rs --probe --json` — JSON válido e classificação correta do host.
- **T3:** Matriz `--dry-run --json` em `{poor, normal, high} × {shared, dedicated}` + erro em `--profile shared --cdp-pipe`.
- **T4:** `--autostart enable|status|disable` em `XDG_CONFIG_HOME` temporário (modo `0600`).
- **T5:** Instância única + `--ctl status|quit` com navegador mock em `XDG_RUNTIME_DIR` temporário.
- **T6:** Lançamento real de Chrome/Edge `--app=https://gemini.google.com/app` em `xvfb-run -a dbus-run-session` com `XDG_*` isolados, verificação de `/proc/<pid>/cmdline` e RSS real, encerramento limpo via `--ctl quit`.
- **T7:** Auditoria de `crates/backend-cef` e teste de compilação com `--features cef`.
