# iSync

Sincronizador de músicas para iPod em Rust (macOS), inspirado no formato de banco
documentado pelo [iOpenPod](https://github.com/TheRealSavi/iOpenPod).

## Recursos

- **Janela principal**: área para arrastar músicas/pastas (ou clicar para escolher).
- **Barra de menus**: arraste arquivos direto para o ícone para sincronizar; clique para o menu.
  Fechar a janela mantém o iSync rodando na barra de menus.
- **CD de áudio**: ao inserir um CD aparece o aviso "Importar CD"; se recusar, fica um botão
  menor. Faixas identificadas pelo MusicBrainz (título, artista, álbum, ano, capa).
- **Configurações**: formato (AAC, MP3, ALAC ou manter original) e qualidade; automação
  "importar e sincronizar sempre que um CD for inserido"; ejetar CD/iPod; pular duplicadas.
- **Cancelar** a sincronização/importação a qualquer momento (janela ou menu da barra);
  as músicas já copiadas ficam registradas no iPod.
- **Mais rápido**: leitura sequencial do CD + conversão em paralelo + cópia para o iPod em pipeline.
- **Biblioteca**: lista do iPod com busca, filtro Músicas/Podcasts, seleção e exclusão em massa.
- **Podcasts**: áudios com mais de 10 min (configurável) geram a pergunta "são podcasts?".
  Podcasts vão para o menu Podcasts do iPod (agrupados por programa), lembram a posição e
  ficam fora do aleatório. Formato próprio para podcasts (padrão AAC 64 kbps mono, ~29 MB/h).
- **Linha de comando**: `iSync arquivo.mp3 pasta/ …` sincroniza esses itens ao abrir.
- **Ejetar iPod** pelo botão ⏏ da janela ou pelo menu da barra.
- **Metadados sempre completos**: nome, artista, álbum e capa são gravados no arquivo e no
  iPod (ArtworkDB). Sem capa embutida → busca no Cover Art Archive → capa gerada.

## iPods suportados

Classic (6/6.5/7G, assinatura HASH58), Video (5G), nano 1G–4G, mini, Photo e anteriores.
nano 5G/6G/7G usam iTunesCDB/SQLite + HASH72/HASHAB e **ainda não são suportados**.

## Requisitos e build

```bash
brew install ffmpeg
```

```bash
./bundle.sh   # gera target/iSync.app
```

Antes de cada gravação o `iTunesDB` anterior é salvo como `iPod_Control/iTunes/iTunesDB.isync-backup`.

## Licença

GPL-3.0-or-later (contém lógica portada do iOpenPod, que é GPL-3.0).
