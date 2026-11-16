# Validação 3.6.0

A versão 3.6.0 permite que `publish_assets` e `publish_folder` publiquem animações locais: arquivos `.rbxm` ou `.rbxmx` com um único `KeyframeSequence` ou `CurveAnimation` na raiz. O upload usa o pipeline de publicação existente: job, `get_job`, `retry_failed`, cache SHA-256 por perfil/grupo/tipo, backoff de rate limit, moderação e permissões.

## Comportamento validado

- `.rbxm` binário sobe byte a byte; `Loop`, `Priority`, keyframes, poses e markers permanecem como exportados.
- `.rbxmx` é recodificado em binário e decodificado de novo. O upload é recusado se Loop, Priority, keyframes, curvas, duração ou número de instâncias mudarem.
- Raiz Model/Folder, várias raízes, KeyframeSequence sem Keyframe, CurveAnimation sem curvas e arquivos que não são modelos Roblox falham por arquivo, com motivo legível.
- `assetType` no topo vale para os arquivos sem `type`; o tipo por arquivo continua tendo prioridade e precisa corresponder à extensão.
- `publish_folder` sem `assetType` inclui `.rbxm`/`.rbxmx` só quando o conteúdo é um clip, preservando pastas com outros modelos. Com `assetType`, a listagem é filtrada por tipo antes do glob.
- O cache de animação é separado dos outros tipos e não é afetado por `normalizeCenter`.
- O dry run retorna `count`, `assetType`, `byType`, `errors`, destino, permissões, estimativa de quota e `animation` por arquivo (`className`, `clipName`, `loop`, `priority`, `keyframes`, `curves`, `durationSeconds`, `sourceFormat`, `convertedToBinary`).
- O resultado publicado contém `path`, `assetId`, `assetType: "Animation"`, `moderation`, `permission.status` e `animation`. `recheck_moderation` e `retry_failed` usam o mesmo rastreamento dos outros uploads.

## Testes automatizados

Testes Rust novos cobrem upload binário byte a byte, conversão XML verificada, CurveAnimation, rejeições acionáveis, defaults de propriedades ausentes, nomes de `AnimationPriority`, cache por tipo e listagem de pasta com autodetecção, filtro por tipo e glob. Testes TypeScript cobrem o dry run de pasta com `assetType`, aplicação do tipo por arquivo, nomes personalizados e rejeição de tipos inválidos.

A suíte completa passou: formatação, build do plugin, typecheck, lint, 300 testes TypeScript, build do app, `cargo check`, clippy com `-D warnings` e 206 testes Rust.

Nenhum upload real foi feito nesta validação; a primeira publicação real fica a cargo do dono do grupo, começando pelo `dry_run`.
