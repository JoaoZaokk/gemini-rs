# Comparativo Completo & Diagnóstico Triss/OpenCode: `gemini-rs`

**Data:** 2026-12-08  
**Base comum:** [SPEC.md](file:///home/joaoz/projetos/utilidades/Gemini_Linux_Rust/SPEC.md) (`3db3062` em `main`)  
**Worktrees preservadas:**
- **Hydrogen Team (`impl/hydrogen`, `f293a93`):** `.claude/worktrees/hydrogen` (5 subagentes paralelos `flash`: H1 Arquiteto → 3× H2 Paralelo → H3 Integrador)
- **MiMo 2.6 Pro (`impl/mimo-2.6-pro`, `a66d4e3`):** `.claude/worktrees/mimo-2.6-pro` (1 agente monolítico `coder` via `triss coder run --model triss-worker/mimo-v2.6-pro`)

> Todos os resultados marcados com `[MEDIDO]` foram executados diretamente contra os binários compilados e o banco SQLite real do OpenCode nesta sessão, sem confiar nos auto-relatos dos agentes.

---

## Parte 1 — Investigação dos Timeouts no Triss / OpenCode (`[MEDIDO]`)

### 1.1 Causa raiz encontrada em `opencode.db` e `opencode.json`
Inspecionando `/home/joaoz/.local/share/opencode/opencode.db` e `/home/joaoz/.config/opencode/opencode.json`:

1. **Bloat de ~267k tokens de MCP logo no turno 1:** o agente `3090` desabilitava os 6 servidores MCP pesados (`rea_*`, `comfy-mcp_*`, `playwriter_*`, `google-hub_*`, `triss_*`, `bancada_*`), mas o agente `coder` (`~/.config/opencode/agents/coder.md`) herdava todos os MCPs globais. Resultado: `msg[1]` já entrava com **`266.813`–`268.545` tokens** antes mesmo de ler o projeto.
2. **Desperdício de raciocínio e micro-turnos `bash`:** nas rodadas 1–3, o MiMo 2.6 Pro fez `125` chamadas `bash` para `25` `write`, gerando **`90.256` tokens de `reasoning`** contra `63.172` visíveis. Na rodada 3, apenas 4 turnos (`msg[21]` `262,3s`, `msg[19]` `165,8s`, `msg[38]` `117,2s`, `msg[14]` `93,5s`) consumiram **`638,8s` (10m39s)** de raciocínio/latência.
3. **Detalhe importante do `triss` (`src/commands/coder.js`):** o `triss` valida `provider["triss-worker"]` por `isDeepStrictEqual` contra sua definição fixa (por isso adicionar `"options"` direto em `provider["triss-worker"]` é rejeitado). Já `"agent.coder.tools"` e `"agent.coder.options"` passam pelo `opencode debug config --pure` normalmente.
4. **Por que `reasoningEffort: "medium"` em `agent.coder.options` não baixou o reasoning no `triss-worker`:** o provider `triss-worker` usa `@ai-sdk/openai-compatible` (Chat Completions) em `token-plan-sgp.xiaomimimo.com/v1`, onde o total de tokens de raciocínio na rodada 4 continuou na mesma faixa (`39.083` vs `37.296` na rodada 3). O ganho real veio do corte dos 6 MCPs no `coder`.

### 1.2 Antes vs Depois no `opencode.db` (`[MEDIDO]`)

| Métrica | Rodada 1 (`task-85`) | Rodada 2 (`task-125`) | Rodada 3 (`task-164`) | **Rodada 4 (`task-276`, pós-ajuste)** | Variação (R3 → R4) |
|---|---:|---:|---:|---:|---|
| **Tokens no turno 1 (`msg[1]`)** | `267.305` | `268.435` | `266.722` | **`22.881`** | **-91,4%** |
| **`cache_read` acumulado** | `8.442.496` | `14.971.264` | `12.350.464` | **`3.820.672`** | **-69,1%** |
| **Mediana de latência por turno** | ~`25,0 s` | ~`25,4 s` | `21,2 s` | **`13,8 s`** | **-34,9%** |
| **Turns com `read` vs `bash`** | `0 read` / `30 bash` | `0 read` / `51 bash` | `0 read` / `44 bash` | **`16 read` / `21 bash`** | Mais direto |
| **Status ao fim do prazo** | Timeout (20m) | Timeout (25m) | Timeout (25m) | Timeout (20m) já com **112 testes verdes** | Faltou só `clippy`/release/`ci/` |

---

## Parte 2 — Placar Head-to-Head (`impl/hydrogen` vs `impl/mimo-2.6-pro`) `[MEDIDO]`

| Dimensão / Teste | Hydrogen Team (`impl/hydrogen`, `f293a93`) | MiMo 2.6 Pro (`impl/mimo-2.6-pro`, `a66d4e3`) | Melhor |
|---|---|---|---|
| **Tempo até entrega completa** | **~10 min** (1 rodada H1→3×H2→H3, commit feito) | **90 min** (4 rodadas: 20m + 25m + 25m + 20m; parou no `clippy`) | **Hydrogen** |
| **Linhas de código Rust (`crates/`)** | `5.276` linhas | `5.801` linhas | Empate (Hydrogen mais enxuto) |
| **Crates e `ci/` entregues** | 8/8 crates + `ci/gate-isa.sh` + `ci/e2e.sh` + `gemini-rs-fetch-cef` bin | 8/8 crates (sem `ci/gate-isa.sh` nem `ci/e2e.sh`) | **Hydrogen** |
| **T0 — `cargo test --workspace`** | **60/60** OK (`0` falhas) | **112/112** OK (`0` falhas) | **MiMo** (mais casos unitários) |
| **T0 — `cargo clippy --all-targets -D warnings`** | **0 warnings** (PASS) | **0 warnings** (PASS) | Empate |
| **T0 — `#![forbid(unsafe_code)]` (7 crates puros)** | **7/7** com `forbid(unsafe_code)`; `0` `unsafe` fora de `backend-cef` | **7/7** com `forbid(unsafe_code)`; `0` `unsafe` fora de `backend-cef` | Empate |
| **T0 — Binário release (`RUSTFLAGS=""`)** | **`3.179.104` bytes** (`3,18 MB`) | **`3.196.328` bytes** (`3,20 MB`) | Empate (`-17 KB` Hydrogen) |
| **T1 — Gate ISA (`objdump -d`)** | **`0` AVX-512** · `30` `ymm` (loop `vpcmpeqb`/`vpmovmskb` do `memchr`/stdlib) | **`0` AVX-512** · `30` `ymm` | Empate |
| **T2 — `--probe --json` no host** | `94.101 MiB`, `32t`, `AVX2=true`, `vram=2048` (`amd`), `high/93` | `94.101 MiB`, `32t`, `AVX2=true`, `vram=2048`, `gpu_vendors=["amd","nvidia"]`, `high/93` | **MiMo** (reporta ambos vendors + cgroup/AC) |
| **T3 — Matriz `--dry-run --json`** | PASS; preserva `score: 93` real ao simular `--tier poor` | PASS; zera `score: 0` ao simular `--tier poor` | **Hydrogen** |
| **T3 — `--profile shared --cdp-pipe` & `--backend cef`** | Rejeita com erro claro (exit 1) | Rejeita com exit `2` (opções inválidas) e `1` + `--json` estruturado | **MiMo** (exit code `2` + JSON de erro) |
| **T4 — `--autostart` isolado (`0600`)** | PASS (`mode 600`, escrita atômica) | PASS (`mode 600`, escrita atômica) | Empate |
| **T5 — Instância única + IPC (`--ctl`)** | PASS (`1` mock spawn, JSON no `--ctl status`, socket limpo) | PASS (`1` mock spawn, texto no `--ctl status` / JSON com `--json`, socket limpo) | **Hydrogen** (`--ctl` JSON padrão + `--show` consistente) |
| **T6 — Chrome real (`Xvfb` + `dbus`) `Normal`** | **11 procs · `1.121.220 KB` RSS · `0` órfãos** | **11 procs · `1.095.912 KB` RSS · `0` órfãos** | Empate (variância normal de cold start) |
| **T6 — Chrome real (`Xvfb` + `dbus`) `Poor`** | **10 procs · `1.051.976 KB` RSS · `0` órfãos** | **10 procs · `1.020.148 KB` RSS · `0` órfãos** | Empate (`Poor` economiza ~69–76 MiB e 1 proc nos dois) |
| **T7 — Backend 3 (`backend-cef`)** | `--features cef-download` compila 0 warnings; `runtime.rs` usa `browser_view_create` + `window_create_top_level` + `WindowDelegate::can_close` + `IpcUiTask` (`Show`/`Hide`/`Quit` reais) | `--features cef-download` compila (2 warnings se sem feature); **bug em `cef_impl.rs:119`** (`if created != 0` aborta o loop no sucesso, pois CEF retorna `1` no sucesso) + `do_close` não esconde janela real | **Hydrogen** |

---

## Parte 3 — Análise Qualitativa e Veredicto

### Onde o **Hydrogen Team** foi superior
1. **Confiabilidade e velocidade de execução:** entregou 100% do workspace, scripts de CI e commit limpo em **~10 minutos** (vs 4 rodadas / 90 min do agente único).
2. **Backend 3 (`crates/backend-cef/src/runtime.rs`):** usou corretamente a Views API do CEF 158.1 (`browser_view_create` + `window_create_top_level` + `WindowDelegate::can_close` → `window.hide()` + `IpcUiTask` via `post_task(ThreadId::UI, ...)`), entregando `Show`/`Hide`/`Quit` reais sem bug de inversão booleana.
3. **Sem duplicação de flags:** `backend-chromium` delega diretamente para `tier::build_browser_flags`, mantendo uma única fonte da verdade.
4. **Coerência no `--dry-run`:** mantém o `score` real da máquina mesmo quando o usuário força `--tier poor`.

### Onde o **MiMo 2.6 Pro** foi superior
1. **Profundidade dos testes unitários:** **112 testes** (vs 60 do Hydrogen), com cobertura mais rica em `probe` (`18` testes com casos cgroup/NVIDIA/AMD/PSI), `tier` (`18` testes) e `os-linux` (`20` testes incluindo colisão de lock e socket órfão).
2. **Qualidade de CLI/UX e Probe:** diferencia `exit code 2` (opção inválida) de `exit code 1` (erro de runtime), suporta `--json` até em erros (`--dry-run --json --backend cef`), e o `probe` lista múltiplos `gpu_vendors` (`["amd", "nvidia"]`) + limites de cgroup explícitos.
3. **Honestidade extra no `--ctl hide` em Chromium:** responde `ok: false` deixando explícito que `hide` não existe no backend Chromium `--app=` (em vez de `ok: true` com `status: "unsupported"`).

### Veredicto Final
- **Vencedor para merge em `main`:** **`impl/hydrogen` (`f293a93`)**, porque terminou de ponta a ponta em 10 min, tem os scripts `ci/gate-isa.sh` e `ci/e2e.sh`, não tem o bug booleano em `backend-cef/cef_impl.rs:119` e já está pronto para produção no Backend 1 (`chromium --app=`).
- **O que vale portar do `impl/mimo-2.6-pro` (`a66d4e3`) para `main` depois:** a suíte extra de testes de `probe`/`os-linux`, a detecção multi-GPU no `--probe` e a convenção `exit code 2` para opções inválidas.
