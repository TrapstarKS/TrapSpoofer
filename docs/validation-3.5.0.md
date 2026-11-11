# Validação do transporte 3.5.0

Validado em 11/11/2026 no macOS, com build local do aplicativo, plugin incluído e MCP HTTP. As duas janelas de teste usaram cópias locais de uma fixture sem scripts; as places de trabalho não foram modificadas.

## Verificações automatizadas

- 298 testes TypeScript, typecheck e ESLint passaram.
- 198 testes Rust e Clippy com `-D warnings` passaram.
- Build do aplicativo e do plugin, formatação e 28 testes do patcher de animações passaram.
- A fixture Luau do exportador passou: IDs distintos para nomes duplicados, CFrame, Size, PBR, Sky, valores Content, alterações durante captura, limites e cancelamento.
- Os testes existentes `local_references.luau` e `mesh_apply.luau` têm falhas de mocks reproduzidas no HEAD anterior. Não contam como validação aprovada desta entrega.

## Downloads autenticados reais

Job `7ea81fea-f8de-44ab-8fad-ce4d7d49f73d`: **2/2 downloaded**, `cacheHit:false`, `partial:false`, nenhum ID publicado ou permissão concedida no resultado.

| Asset        | Tipo/formato real | Bytes | SHA-256                                                            |
| ------------ | ----------------- | ----: | ------------------------------------------------------------------ |
| `6768815182` | mesh / mesh       | 20877 | `2b7778bfd6228e27f720d851a053e1edef321e14ca30aa953931da8580b0f8c8` |
| `6768855747` | image / png       | 99479 | `b9bf4cb11cdb25da2a62eb2bb5370d687a804714d3cbfac6d16f8b42f275cf0a` |

Tamanho e hash foram recalculados dos arquivos locais. Os originais e a resposta integral estão em `tmp/transport-validation-3.5.0/` no checkout usado no teste; artefatos de execução não são versionados.

- O job `c49423c4-09a0-4526-a445-4f61b894e16f` recebeu cinco referências com quatro IDs únicos: três downloads válidos e um ID inexistente. O erro foi individual, sem impedir os demais; `partial:true`.
- A repetição dos dois IDs no job `691bae3c-e5f8-412e-b78b-a37b8b91c180` devolveu `cacheHit:true` para ambos, com os mesmos hashes.
- O cancelamento do job `3182cb85-fed9-4d6e-be9a-afa5d630899a` preservou os dois arquivos concluídos; os dois pendentes ficaram `cancelled`.
- As barreiras de roteamento para download-only e a proibição de autoaquisição são cobertas pelos testes Rust; o fluxo não passa por publicação, grants ou apply.

## Captura real do Studio

Duas sessões temporárias conectadas ao build 3.5.0. A primeira permaneceu selecionada durante uma captura explicitamente direcionada à segunda; a seleção não foi alterada. Caminho simples `Workspace.Lobby.Map` foi rejeitado como ambíguo. Seletores por classe capturaram o Folder e o Model vazio com IDs distintos.

Job final `8bf94786-40de-424e-afac-26e056879e47`:

- 11 registros, hierarquia consistente e sem propriedades visuais ilegíveis.
- CFrame `[12,3,7,0,-1,0,1,0,0,0,0,1]` e Size `[2,3,4]` conferidos contra a fixture.
- SurfaceAppearance preservou os quatro mapas; Sky preservou as seis faces. As referências repetidas geraram somente dois downloads de IDs únicos.
- Os dois arquivos do bundle tiveram tamanho e SHA-256 conferidos.
- `status:partial`, `complete:false`: o sol e a lua padrões usam URIs locais `rbxasset://`, mantidas em `unresolvedAssets`. O exportador não inventou arquivos nem afirmou completude.

Esta validação confere o transporte e a associação dos dados. Não foi feita importação/renderização no Blender, pois esta entrega não implementa um importador. O mapa de aproximadamente 1.200 partes citado no pedido não estava disponível nesta fixture. Windows e o diretório OneDrive dependem da execução nessa plataforma; os caminhos e testes de filesystem são portáveis, mas isso não substitui o teste no dispositivo do consumidor.
