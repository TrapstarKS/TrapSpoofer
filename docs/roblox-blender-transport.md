# Transporte Roblox → Blender — contrato 3.5.1

O TrapSpoofer fornece dois recursos MCP para preparar arquivos locais: `download_assets` baixa os bytes originais de assets e `export_scene_bundle` captura a descrição visual de uma cena com os assets referenciados. O resultado é um diretório com JSON e arquivos originais. Esta versão não inclui importador para Blender, arquivo `.blend`, conversão para FBX/GLB ou reconstrução automática de materiais.

## Preparação

1. Atualize o aplicativo e o plugin distribuído com a versão 3.5.1. Reabra o Studio para carregar o plugin atualizado, em modo **Edit**.
2. Use `get_status` e escolha o `sessionId` da janela correta. Os dois comandos abaixo exigem esse campo; não usam implicitamente a janela selecionada na interface.
3. Tenha um perfil Roblox autenticado no aplicativo. A sessão do Studio identifica o contexto de leitura; a autenticação do download usa o perfil do aplicativo. Um asset inacessível continua inacessível.
4. Escolha um `outputDir` absoluto, gravável e sem segmentos `..`. Exemplos: `/Users/me/Exports/cena-01` ou `C:\\Exports\\cena-01` em JSON.

A captura e os downloads não alteram o DataModel, não publicam assets, não concedem permissões, não adquirem assets gratuitos e não aplicam substituições de IDs. Os comandos MCP também não abrem o diretório no explorador de arquivos.

## `download_assets`

```json
{
  "assetIds": ["123456789", "987654321"],
  "outputDir": "/Users/me/Exports/assets",
  "sessionId": "<sessionId de get_status>",
  "overwrite": false
}
```

| Campo       | Contrato                                                                                      |
| ----------- | --------------------------------------------------------------------------------------------- |
| `assetIds`  | Obrigatório; 1–10.000 IDs decimais positivos, sempre como strings. Repetições são eliminadas. |
| `outputDir` | Obrigatório; diretório absoluto. Criado se necessário.                                        |
| `sessionId` | Obrigatório; sessão explicitamente conectada.                                                 |
| `overwrite` | Opcional; `false` por padrão. Controla substituição de arquivos existentes.                   |

Não há campos de publicação, permissões, normalização de mesh ou aplicação no Studio. Campos desconhecidos são rejeitados.

A resposta inicial indica que o job começou; não significa que os arquivos já estão prontos:

```json
{
  "started": true,
  "jobId": "<UUID>",
  "requestedCount": 2,
  "uniqueCount": 2,
  "sessionId": "<sessionId>",
  "next": "Call get_job with jobId for downloaded files, hashes and individual errors."
}
```

Use `get_job` para obter `assets`. Cada resultado final contém:

```json
{
  "id": "123456789",
  "assetId": "123456789",
  "status": "downloaded",
  "type": "mesh",
  "format": "mesh",
  "absolutePath": "/Users/me/Exports/assets/meshes/123456789.mesh",
  "localPath": "/Users/me/Exports/assets/meshes/123456789.mesh",
  "byteLength": 12345,
  "sha256": "<64 caracteres hexadecimais>",
  "cacheHit": false,
  "success": true
}
```

`status` é `downloaded`, `error` ou `cancelled`. Em falhas/cancelamento, `success` é `false`, `error` e `errorReason` explicam o motivo, `type` pode ser `unknown`, os caminhos/formato/hash são `null` e `byteLength` é `0`. Enquanto o item está pendente, o resultado pode conter apenas o ID, os metadados conhecidos e `stage`.

O tipo e a extensão vêm do conteúdo recebido, não do nome ou do tipo presumido no scan. Por exemplo, uma imagem válida recebida para um ID inicialmente classificado como mesh vai para `textures/`. Respostas HTML/JSON de erro, arquivos vazios e conteúdo inválido não viram arquivos de sucesso. Imagens passam pelo decodificador; meshes Roblox passam pelo leitor de geometria. Outros formatos reconhecidos usam verificações de cabeçalho/contêiner; isso não equivale a decodificar todos os frames de áudio ou vídeo. Conteúdo binário desconhecido é rejeitado, sem inventar um `.bin`.

### Arquivos, cache e substituição

```text
outputDir/
├── meshes/
│   └── 123456789.mesh
├── textures/
│   └── 987654321.png
├── outros/
│   └── <id>.<extensão detectada>
└── .trapspoofer-downloads/
    └── <id>.json
```

- Meshes originais permanecem `.mesh`; não são centralizados, escalados ou convertidos. Imagens, modelos/animações e mídia também mantêm seus bytes originais.
- `meshes/` recebe o tipo `mesh`; `textures/` recebe `image`; os demais tipos reconhecidos, como `audio`, `video`, `animation` e `model`, vão para `outros/`.
- `.trapspoofer-downloads/<id>.json` guarda o recibo do arquivo, com o mesmo formato do resultado de sucesso. É metadado interno do cache, não outro asset.
- Uma repetição reutiliza o arquivo somente se ID, destino, tipo, tamanho e SHA-256 conferirem. `cacheHit:true` indica essa reutilização.
- Com `overwrite:false`, um arquivo existente sem recibo válido, alterado ou incompatível não é substituído. O item retorna erro. Com `overwrite:true`, o download pode substituir o destino inválido; um cache íntegro ainda pode ser reutilizado.
- Downloads usam arquivos temporários exclusivos. Cancelar remove o temporário em andamento e preserva arquivos já concluídos. Não há limpeza dos originais após o job.

O caminho absoluto aparece no recibo. Ao mover todo o diretório para outra máquina, o consumidor deve resolver os arquivos pelo ID e pela estrutura acima; não deve presumir que os caminhos absolutos antigos continuam válidos.

## `export_scene_bundle`

```json
{
  "sessionId": "<sessionId de get_status>",
  "outputDir": "/Users/me/Exports/cena-01",
  "rootPaths": ["Workspace.Mapa"],
  "includeLighting": true,
  "includeMaterialVariants": true,
  "downloadAssets": true
}
```

| Campo                     | Contrato                                                                                 |
| ------------------------- | ---------------------------------------------------------------------------------------- |
| `sessionId`               | Obrigatório; sessão explicitamente conectada, com plugin que suporte exportação de cena. |
| `outputDir`               | Obrigatório; diretório absoluto. Um `manifest.json` existente nunca é sobrescrito.       |
| `rootPaths`               | Lista de 1–128 caminhos. Use este campo **ou** `roots`.                                  |
| `roots`                   | Lista de 1–128 seletores descritos abaixo. Use este campo **ou** `rootPaths`.            |
| `includeLighting`         | Opcional; `true` por padrão. Acrescenta `Lighting` e seus descendentes.                  |
| `includeMaterialVariants` | Opcional; `true` por padrão. Acrescenta `MaterialService` e seus descendentes.           |
| `downloadAssets`          | Opcional; `true` por padrão. Baixa os IDs únicos referenciados após a captura.           |

Uma raiz inclui seus descendentes capturáveis. Raízes sobrepostas não duplicam instâncias. `Lighting` e `MaterialService` são acrescentados mesmo quando estão fora das raízes escolhidas.

A resposta inicial contém `started`, `jobId`, `sessionId` e `manifestPath`. O caminho anunciado pode ainda não existir: o arquivo final é criado após a conclusão ou a finalização parcial da operação. Use um diretório novo para cada captura.

### Raízes com nomes duplicados

Caminhos usam nomes separados por ponto, com prefixo `game.` opcional. Um caminho ambíguo gera erro; o comando não escolhe silenciosamente a primeira instância. Quando necessário, use:

```json
{
  "sessionId": "<sessionId>",
  "outputDir": "/Users/me/Exports/cena-02",
  "roots": [
    { "path": "Workspace.Mapa.Peca", "className": "MeshPart", "ordinal": 2 },
    { "id": "<token de instância registrado no scan desta sessão>" }
  ]
}
```

Cada seletor exige exatamente um de `id` ou `path`. `className` filtra a classe exata no destino. `ordinal` começa em **1** e seleciona entre os candidatos resultantes da travessia completa do caminho e do filtro de classe. Duplicações em ancestrais também podem produzir vários candidatos. A ordem é a ordem atual dos filhos no Studio; o ordinal não é uma identidade persistente. Nomes que contenham ponto são melhor selecionados pelo token de instância.

Há duas identidades diferentes:

- `roots[].id` usa um token de instância viva registrado pelo scan da mesma sessão. Um token ausente ou obsoleto gera erro.
- `instances[].id`, como `instance-42`, é atribuído dentro daquela captura. `parentId`, `rootIds` e referências internas usam esse ID. Ele não é um token para iniciar outra captura. `instances[].instanceId` é o token vivo associado à instância, registrado durante a captura e reutilizável como `roots[].id` nessa sessão enquanto permanecer válido.

Duas instâncias com o mesmo nome e caminho textual continuam sendo dois registros distintos. O consumidor deve reconstruir a hierarquia por `id`/`parentId`, nunca por `name` ou `path`.

## Formato persistente do bundle

A estrutura de downloads é a mesma de `download_assets`, com `manifest.json` na raiz:

```text
cena-01/
├── manifest.json
├── meshes/<id>.mesh
├── textures/<id>.<ext>
├── outros/<id>.<ext>
└── .trapspoofer-downloads/<id>.json
```

Durante a captura pode existir `manifest.json.part-<jobId>`. Esse arquivo não é um manifesto concluído. Interrupções abruptas do aplicativo podem deixá-lo no disco.

Exemplo reduzido de um manifesto final:

```json
{
  "schemaVersion": 1,
  "units": "studs",
  "coordinateSystem": "Roblox Y-up",
  "sessionId": "<sessionId>",
  "instances": [
    {
      "id": "instance-1",
      "name": "Mapa",
      "className": "Model",
      "path": "Workspace.Mapa",
      "pivot": [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1],
      "properties": {},
      "attributes": {},
      "tags": [],
      "assetReferences": [],
      "unreadableProperties": [],
      "unsupportedProperties": []
    },
    {
      "id": "instance-2",
      "parentId": "instance-1",
      "name": "Peca",
      "className": "MeshPart",
      "path": "Workspace.Mapa.Peca",
      "worldCFrame": [10, 2, 3, 0, -1, 0, 1, 0, 0, 0, 0, 1],
      "size": [4, 2, 6],
      "geometry": { "status": "asset", "kind": "MeshPart" },
      "properties": {
        "Color": { "type": "Color3", "components": [1, 0.5, 0.25] },
        "Material": {
          "type": "EnumItem",
          "enumType": "Enum.Material",
          "name": "Plastic",
          "value": 256
        }
      },
      "assetReferences": [
        { "property": "MeshId", "uri": "rbxassetid://123456789", "assetId": "123456789" }
      ]
    }
  ],
  "jobId": "<UUID>",
  "rootIds": ["instance-1"],
  "status": "finished",
  "complete": true,
  "consistent": true,
  "scriptsIncluded": false,
  "instanceCount": 2,
  "capturedAt": "<data ISO 8601>",
  "downloadAssets": true,
  "assets": [],
  "missingAssets": [],
  "unsupportedGeometry": [],
  "unresolvedAssets": [],
  "unreadablePropertyCount": 0,
  "unsupportedPropertyCount": 0,
  "unsupportedGeometryCount": 0
}
```

O exemplo omite propriedades e o recibo do mesh para encurtar. Em um bundle real completo, `assets` contém os resultados dos downloads necessários. Campos opcionais podem estar ausentes, principalmente em capturas interrompidas; não presuma que todo registro tem geometria, pai, pivot ou transform. Coleções vazias produzidas pelo plugin podem aparecer como arrays vazios; trate-as como vazias mesmo quando representam um mapa de propriedades/atributos.

`MaterialService.properties.BaseMaterialOverrides` preserva cada override global por nome do material, incluindo `variantName` e `variantRef` com o ID da instância `MaterialVariant`.

### Transformações e valores

`worldCFrame` e `pivot` são arrays de 12 números na ordem de `CFrame:GetComponents()`:

```text
[x, y, z, r00, r01, r02, r10, r11, r12, r20, r21, r22]
```

Os primeiros três números são posição; os nove seguintes formam a matriz de rotação por linhas. O espaço é o do Roblox, com Y para cima; `worldCFrame` é a transformação mundial, não uma transformação relativa ao `parentId`. `size` usa `[X,Y,Z]`. Distâncias e dimensões permanecem em **studs**, sem conversão automática para metros, sem troca de eixos e sem normalização de escala. Um consumidor Blender precisa aplicar uma convenção explícita e consistente para os eixos e a unidade.

`properties` e `attributes` preservam valores simples e usam objetos tipados para valores Roblox. Exemplos principais:

| Valor                  | Representação                                                                                                                                                                |
| ---------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CFrame`               | `{ "type":"CFrame", "components":[12 números] }`                                                                                                                             |
| `Vector3` / `Vector2`  | `{ "type":"Vector3", "components":[x,y,z] }`, ou dois componentes                                                                                                            |
| `Color3`               | `{ "type":"Color3", "components":[r,g,b] }`                                                                                                                                  |
| `EnumItem`             | `{ "type":"EnumItem", "enumType":"Enum.…", "name":"…", "value":n }`                                                                                                          |
| Referência a instância | `{ "type":"Instance", "id":"instance-N", "external":false, "path":"…", "className":"…" }`; fora da captura, `external:true` e um ID `external:<token>` preserva a identidade |
| `Content`              | `{ "type":"Content", "uri":"…", "assetId":"…" }` quando existe URI utilizável                                                                                                |
| Sequências             | `{ "type":"NumberSequence" }` ou `{ "type":"ColorSequence" }`, com `keypoints`, `time`, `value` e, quando aplicável, `envelope`                                              |
| Valor não portável     | `{ "type":"…", "unsupported":true, "reason":"…" }`                                                                                                                           |

Também há representações tipadas para `BrickColor`, `NumberRange`, `UDim`, `UDim2`, `Rect`, `PhysicalProperties`, `Font`, `Ray`, `DateTime`, `Faces` e `Axes`. Não converta esses objetos em strings descartando seus componentes. Propriedades que o Studio não conseguiu ler são listadas em `unreadableProperties`; valores sem representação portável aparecem em `unsupportedProperties`. Strings acima de 16 KiB são marcadas como não suportadas. Números escalares não finitos são preservados como `{ "type":"number", "nonFinite":"positiveInfinity" }`, `negativeInfinity` ou `nan`.

## Completude, limites e leitura no Blender

`done:true` significa que o job terminou. **`complete:true` no bundle** significa que a captura foi consistente, todos os assets identificados foram obtidos, e não foram reportadas geometrias, propriedades ou referências não suportadas. São condições diferentes.

A captura monitora alterações de propriedades, atributos e hierarquia. Uma mudança durante a leitura causa falha de consistência (`SCENE_CHANGED`); repita a captura em um diretório novo mantendo a cena parada. A operação não congela o Studio para criar um snapshot atômico.

Limitações explícitas:

- `Script`, `LocalScript`, `ModuleScript` e outros `LuaSourceContainer` são excluídos. Nenhum `Source` ou `ScriptGuid` é exportado; selecionar um script como raiz gera erro.
- `Part`, `WedgePart` e `CornerWedgePart` descrevem primitivas. `MeshPart` referencia o mesh original. `SpecialMesh`, `Decal`, `Texture`, `SurfaceAppearance` e variantes de material conservam suas propriedades/referências; o consumidor precisa implementá-las.
- CSG (`UnionOperation` e outros `PartOperation`) e voxels de `Terrain` não têm geometria exportada. São listados em `unsupportedGeometry`; não há substituição silenciosa por caixas.
- `Content.Object` sem URI portável exige materialização externa e é marcado como não suportado. URIs locais, como `rbxasset://…`, sem ID numérico ficam em `unresolvedAssets`; o bundle não copia automaticamente esses arquivos locais.
- Assets privados, removidos ou bloqueados podem falhar no download. `missingAssets` contém os IDs sem arquivo concluído; `assets` conserva o erro individual. Com `downloadAssets:false`, as referências continuam no manifesto e os IDs não baixados permanecem em `missingAssets`.
- Lighting, Sky, Atmosphere, efeitos de pós-processamento, luzes e partículas são dados de cena. Sua presença no JSON não garante equivalência visual no renderizador do Blender.
- A captura tem limite de 250.000 instâncias, chunks de até 64 registros e limites de tamanho por registro/transporte. Falta de progresso ou desconexão da sessão termina o job com erro; não implica cena completa.

Um consumidor deve primeiro validar `schemaVersion`, `complete`, `consistent` e as listas de pendências, construir a hierarquia pelos IDs, aplicar os transforms mundiais sem dupla transformação pelo pai e associar cada `assetReferences[].assetId` ao recibo correspondente em `assets`. Não derive o caminho do arquivo pela extensão presumida: use `absolutePath`/`localPath`, ou ID/tipo/formato ao realocar o bundle.

## Acompanhamento, cancelamento e repetição

```json
{ "jobId": "<UUID>", "waitSeconds": 30 }
```

Esse é o argumento de `get_job`. `waitSeconds` é limitado a 600 segundos; `waitUntilDone:true` espera até uma hora. Se o limite expirar, a resposta preserva o andamento e pode conter `done:false`; consulte novamente o mesmo `jobId`. `summary:true` retorna contagens/falhas sem a lista completa de assets. Para estes comandos, `includeMappings:true` não cria IDs novos ou mapeamentos de publicação.

Downloads usam o ciclo `queued` → `running` → `finished`/`failed`. Bundles também expõem `capturing`, `downloading`, `partial` e `cancelled`. Consulte sempre os resultados individuais, `counts` e o manifesto: o estado resumido do histórico pode normalizar uma operação parcial com falhas para `failed`.

Para cancelar:

```json
{ "jobId": "<UUID>" }
```

Passe esse argumento a `cancel_job`. O campo é opcional na API, mas fornecê-lo evita cancelar o job atual por engano. `{ "cancelled":true }` confirma o pedido, não a finalização instantânea; continue com `get_job`. Um ID que não seja o job ativo pode retornar `cancelled:false`.

No cancelamento, arquivos concluídos são preservados. Um bundle pode ser finalizado com manifesto parcial e `complete:false`, contendo apenas os registros e arquivos já obtidos. Não trate `manifest.json.part-*` como final se o processo foi encerrado antes dessa finalização.

Para repetir downloads, chame `download_assets` com os mesmos IDs e diretório; o cache íntegro evita transferências repetidas. Para uma nova captura, use `export_scene_bundle` com outro diretório, pois o manifesto anterior nunca é sobrescrito. `retry_failed` rejeita jobs de download/bundle: não os encaminha ao publicador.

O histórico local guarda os jobs concluídos e permite `get_job` por UUID, inclusive após reiniciar o aplicativo. O JSON de transporte é `manifest.json`; o histórico e o cache não substituem esse manifesto. Segredos de autenticação não fazem parte dos arquivos exportados.

## Verificação desta versão

A cobertura automatizada inclui validação dos argumentos MCP, sessão explícita, deduplicação de IDs, impedimento de publicação/autoaquisição no download, detecção de arquivos corrompidos, preservação dos bytes de meshes, SHA-256/cache/substituição, identidade de instâncias duplicadas, ordem de páginas, isolamento de sessão e finalização de manifestos parciais.

A execução focal do backend de download passou com 44 testes. A suíte completa e os downloads/capturas reais estão registrados em [Validação 3.5.1](validation-3.5.1.md). O schema JSON publicado pelos tools está em [mcp-transport-tools.json](mcp-transport-tools.json).
