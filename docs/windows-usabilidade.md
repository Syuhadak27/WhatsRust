# Windows: estado atual (build CEF)

> Este documento substituiu a descrição do antigo protótipo Tauri/WebView2
> (múltiplas WebViews, `sessions.rs`, instalador NSIS 0.6.x). Essas peças
> não existem mais no código: o app atual é Rust + winit + CEF em uma
> única janela, e o instalador Windows ainda não é publicado nas releases.

## Como funciona hoje

- **Uma janela, um navegador CEF.** A conta ativa usa o perfil CEF
  padrão (`default`, o mesmo diretório de cache das versões CEF
  anteriores); as demais contas ficam em `profiles/<id>/`.
- **Trocar de conta reinicia o processo** já no perfil de destino
  (o cache do CEF é fixado na abertura). O seletor no cabeçalho do
  WhatsApp e o painel de configurações chamam o mesmo comando.
- **Conta destacada** (`detach_account`, item do menu só no Windows)
  abre uma segunda instância do executável já com
  `WHATRUST_ACCOUNT=<id>`; cada perfil tem seu próprio lock de
  instância única. "Reintegrar" volta para a janela principal.
- **Settings** abre na mesma janela (navegação para a página local);
  voltar recarrega o WhatsApp Web.
- **Notificações** chegam como toast via `notify-rust`, com ícone do
  remetente quando disponível, gating de foco/horário silencioso/
  bloqueio, e histórico em Diagnóstico.
- **Hotkeys globais**: não há registro de hotkey global do SO neste
  build. Vincule um atalho do Windows ao executável com `--toggle`
  (mostrar/ocultar) — a segunda invocação envia o comando para a
  instância em execução pelo arquivo IPC na pasta de configuração.
  Com a janela focada, os atalhos configurados em Settings > Atalhos
  funcionam (mostrar/ocultar e o blur de privacidade).

## Verificações

```powershell
cargo clippy --locked --all-targets -- -D warnings   # em src-tauri/
cargo test --locked                                  # em src-tauri/
node --test settings-ui/*.test.mjs src-tauri/resources/*.test.mjs
```

Os scripts Playwright antigos (`scripts/test-*.ps1` e templates) foram
removidos: eles exercitavam comandos do bridge Tauri que não existem
mais. A CI roda os testes JS no Windows (`smoke-windows`) e no macOS
(`check`).

## Limites conhecidos

- Não há instalador Windows publicado ainda; `install.ps1` procura um
  asset `.exe`/`.msi` na release e, enquanto ele não existir, falha com
  uma mensagem clara em vez de baixar a coisa errada.
- O build Windows compila a partir do código (`cfg(windows)`), mas a CI
  só executa os testes JS — um build completo do CEF no Windows ainda
  precisa ser exercitado no workflow de release antes de publicar.
- Abrir o Settings recarrega a página do WhatsApp ao voltar (a mesma
  janela hospeda os dois), então rascunhos e posição de rolagem não são
  preservados entre Settings e conversa.
