<p align="center">
  <img src="assets/app-icon-512.png" alt="Ícone do iSync" width="128" height="128">
</p>

<h1 align="center">iSync</h1>

<p align="center">
  Sincronizador de músicas e podcasts para iPod, escrito em Rust.<br>
  macOS · Linux · Windows
</p>

<p align="center">
  <img src="docs/screenshots/sincronizar.jpg" alt="Tela Sincronizar do iSync" width="720">
</p>

Inspirado no formato de banco documentado pelo [iOpenPod](https://github.com/TheRealSavi/iOpenPod).

## Telas

**Configurações**: formato de sincronização, podcasts, CDs de áudio, metadados e opções do iPod.

<p align="center">
  <img src="docs/screenshots/configuracoes.jpg" alt="Configurações: formato de sincronização, podcasts e CDs de áudio" width="49%">
  <img src="docs/screenshots/configuracoes-2.jpg" alt="Configurações: metadados, opções do iPod e notificações" width="49%">
</p>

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

### Outras plataformas

```bash
brew install zig && cargo install --locked cargo-zigbuild
./build-all.sh   # dist/: macOS universal, Linux x86_64/arm64, Windows x86_64/arm64
```

| Recurso | macOS | Linux | Windows |
|---|---|---|---|
| Sincronizar, biblioteca, podcasts | ✓ | ✓ | ✓ |
| Ícone na barra de menus | ✓ | — (fechar a janela encerra o app) | — (idem) |
| Importar CD de áudio | ✓ | — | — |
| Ejetar iPod | `diskutil` | `udisksctl` / `gio` / `umount` | Explorer (Shell) |

No Linux é preciso glibc 2.28+ e `ffmpeg` no PATH; no Windows, `ffmpeg.exe` e `ffprobe.exe`
no PATH ou na mesma pasta do `iSync.exe`.

Antes de cada gravação o `iTunesDB` anterior é salvo como `iPod_Control/iTunes/iTunesDB.isync-backup`.

## Licença

GPL-3.0-or-later (contém lógica portada do iOpenPod, que é GPL-3.0).
