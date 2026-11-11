# Validação 3.5.1

A versão 3.5.1 preserva também os overrides globais de MaterialService. As entradas nativas `PlasticName`, `WoodName` e equivalentes são `NotScriptable`; o exportador usa `GetBaseMaterialOverride` e `GetMaterialVariant`, sem setters.

A validação principal de download, cache, cancelamento, sessão e cena permanece em [Validação 3.5.0](validation-3.5.0.md). O backend de download e os schemas de entrada não mudaram nesta correção.

## Teste adicional ao vivo

Plugin 3.5.1 executado sobre o app publicado 3.5.0, que usa o mesmo protocolo de captura. A fixture local continha um MaterialVariant `CustomPlastic` e o override nativo de Plastic apontando para ele.

Job `b768bc79-733f-418c-be7c-a0bfd5d1508d`: seis registros, captura consistente. Resultado conferido no manifesto:

```json
{
  "BaseMaterialOverrides": {
    "Plastic": {
      "variantName": "CustomPlastic",
      "variantRef": {
        "type": "Instance",
        "id": "instance-5",
        "external": false,
        "path": "MaterialService.CustomPlastic",
        "className": "MaterialVariant"
      }
    }
  }
}
```

O ID coincide com o registro MaterialVariant exportado. O job usou `downloadAssets:false`, portanto terminou corretamente como parcial, com os três assets referenciados listados como ausentes. Nenhuma place de trabalho foi alterada.

O teste Luau cobre o vínculo por ID, falha de resolução da variante e ausência de chamadas aos setters. Build do plugin, testes Luau, typecheck e formatação passaram. Os 298 testes TypeScript e 198 testes Rust da base validada permanecem documentados no relatório anterior.
