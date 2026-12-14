# Форматы инспектора

Карта охватывает 412 расширений и составных суффиксов из реестров Flit и распространённых семейств без отдельного декодера. Регистр не важен. Пользовательские каталоги не сканируются. Источники правил — [ядро](../../crates/flit-core/src/preview.rs), [синтаксисы](../../crates/flit-core/src/preview/syntax.rs), [воркер](../../crates/flit/src/preview.rs), [метаданные](../../crates/flit-fileinfo/src/lib.rs) и [архивы](../../crates/flit-core/src/archive.rs).

| Расширения | Представление |
| --- | --- |
| azw, azw3, azw4, cb7, cbr, cbt, cbz, chm, djv, djvu, epub, fb2, fb3, fbz, kepub, kfx, lit, lrf, mobi, oxps, pdb, prc, xps | Книга или комикс, обложка и метаданные |
| cer, crt, der, p7b, p7c, p7m, p7s, pem | Сертификаты и подписи, сведения без чтения закрытого ключа |
| ax, axf, cpl, dll, drv, efi, elf, exe, ko, ko.xz, ko.zst, mui, node, o, ocx, scr, so, sys, winmd | Сведения PE или ELF при наличии данных |
| pdf | Страницы PDF, затем системный обработчик |
| svg, svgz | Векторная графика, затем XML или карточка |
| arw, cr2, dng, nef, nrw, orf, pef, rw2, sr2 | Встроенный снимок RAW, затем декодер Windows или карточка |
| avif, bmp, dds, dib, gif, heic, heif, ico, jfif, jpe, jpeg, jpg, jxl, jxr, png, tif, tiff, wdp, webp | Растр через платформенный декодер |
| aac, ac3, aif, aiff, alac, amr, ape, caf, dts, eac3, flac, m4a, m4b, mid, midi, mka, mp3, oga, ogg, opus, wav, weba, wma, wv | Звук, постер и управление воспроизведением |
| 3g2, 3gp, asf, avi, divx, f4v, flv, m2t, m2ts, m2v, m4v, mkv, mov, mp4, mpeg, mpg, mts, ogv, vob, webm, wmv | Видео и управление воспроизведением |
| markdown, md, mdown, mdx, mkd | Документ Markdown |
| rtf | Обработчик RTF или извлечённый текст |
| csv, tsv | Таблица с заголовком |
| err, log, trace | Журнал с цветом уровня сообщения |
| m3u, m3u8 | Список треков с приглушёнными директивами |
| lrc, srt, vtt | Субтитры с выделенными временными метками |
| ics, vcard, vcf, vcs | Контакты и календарь с выделенными именами полей |
| adoc, apacheconf, asciidoc, asm, ass, bib, clj, crc, cue, diz, edn, elm, ex, exs, fs, fsx, gd, gitattributes, gitignore, glsl, gql, graphql, hcl, hlsl, hs, http, jl, lst, md5, mount, nfo, nim, org, out, pas, pl, pls, pm, po, pot, proto, r, readme, rst, rules, s, sbv, service, sfv, sha1, sha256, sha512, smi, sol, ssa, tcl, tex, text, tf, tfvars, timer, txt, v, vb, vbs, vhd, zig | Обычный текст с проверкой строки запуска |
| rs | Подсветка Rust |
| c, cc, cpp, cxx, frag, fx, h, hh, hpp, hxx, inl, ino, m, mm, vert | Подсветка C/C++ |
| cs, csx | Подсветка C# |
| dart, gradle, groovy, java, kt, kts, scala, swift | Подсветка Java |
| go | Подсветка Go |
| cjs, cts, js, jsx, mjs, svelte, ts, tsx, vue | Подсветка JavaScript |
| gyp, py, pyi, pyw | Подсветка Python |
| gemspec, rake, rb | Подсветка Ruby |
| php | Подсветка PHP |
| bash, bashrc, fish, ksh, profile, sh, zsh, zshrc | Подсветка Shell |
| ps1, psd1, psm1 | Подсветка PowerShell |
| bat, cmd | Подсветка Batch |
| sql | Подсветка SQL |
| lua | Подсветка Lua |
| geojson, har, ipynb, json, json5, jsonc, jsonl, ndjson, webmanifest | Дерево и подсвеченный оригинал JSON |
| htm, html, shtml, xhtml | Режим чтения и подсвеченный оригинал HTML |
| lock, toml | Подсветка TOML |
| yaml, yml | Подсветка YAML |
| cfg, conf, desktop, editorconfig, env, gitconfig, inf, ini, properties, reg, url | Подсветка INI |
| config, csproj, manifest, nuspec, plist, props, resx, targets, vcxproj, xaml, xml, xsd, xsl | Подсветка XML |
| css, less, scss | Подсветка CSS |
| diff, patch | Подсветка Diff |
| mak, make, mk | Подсветка Make |
| containerfile, dockerfile | Подсветка Dockerfile |
| cmake | Подсветка CMake |
| 7z, aar, apk, appx, appxbundle, ear, gz, jar, lha, lzh, msix, msixbundle, nupkg, rar, tar, tar.gz, tar.zst, tgz, tzst, vsix, war, xpi, zip, zst | Список содержимого архива |
| lnk | Цель ярлыка |
| doc, docm, docx, dotx, eml, key, msg, numbers, odp, ods, odt, one, pages, ppt, pptm, pptx, pub, vsdx, xls, xlsm, xlsx | Системный просмотр документа при наличии обработчика |
| cab, cat, msi, msm, msp | Обработчик ОС либо карточка со свойствами и доступной подписью |
| accdb, ai, bak, bin, blend, bz2, dat, db, deb, dmg, dwg, dxf, feather, glb, gltf, img, iso, lz4, mdb, obj, otf, parquet, psd, rpm, sketch, sqlite, sqlite3, stl, tmp, torrent, ttf, vhdx, vmdk, woff, woff2, xcf, xz | Обработчик ОС либо карточка, для малых файлов также проверка на текст |

Известные имена без обычного расширения уточняют синтаксис. Это makefile, gnumakefile, dockerfile, containerfile, cmakelists.txt, gemfile, rakefile, podfile, vagrantfile, brewfile, guardfile, fastfile, jenkinsfile, pkgbuild, apkbuild, .bash_profile, .bash_aliases, .bash_logout, .zprofile, .zshenv, .zlogin, .kshrc, .xprofile, .xinitrc, .gitmodules, .npmrc, .pypirc, .flake8. Суффиксы ts и mts неоднозначны. Для ts сохранён TypeScript, для mts приоритет имеет видео.

Кнопка `</>` переключает текущий файл между оформленным видом и оригиналом. Она стоит перед инструментами текущего вида и сохраняет положение при переключении. Доступна для Markdown, RTF, SVG и SVGZ, таблиц CSV и TSV, FB2, EML, JSON и HTML. Для SVGZ виден распакованный XML. Команда форматирования доступна в нижней строке оригинала для строгого JSON и при обычном просмотре YAML, TOML и XML.

В настройках окна параметр `windows.inspector_view` задаёт вид при выборе файла. По умолчанию используется `rendered`, значение `original` запрашивает исходный текст. Текущий вид участвует в проверке кэша. При переключении отменяются незавершённые запросы прежнего вида. Удержание предыдущего кадра, масштаб текста, полосы прокрутки и фильтр работают в обоих видах.

## Дерево JSON

[Рабочий поток](../../crates/flit/src/preview.rs) читает до 8 МиБ. [Разбор](../../crates/flit-core/src/preview/json.rs) проверяет синтаксис через serde_json и строит плоский индекс по диапазонам текста. Порядок полей, повторяющиеся ключи и запись чисел сохраняются. Для JSONC и JSON5 дополнительно разрешены комментарии и запятые перед закрывающей скобкой. В NDJSON и JSONL каждая непустая строка даёт один элемент общего массива. При ошибке виден подсвеченный исходник с номером строки и столбца, при превышении лимита — исходник с указанием ограничения.

Сводка показывает тип и размер корневого контейнера, число всех узлов, максимальную глубину от корня (корень на глубине 0), размер файла и кодировку. [Панель](../../crates/flit-core/src/ui/preview_pane/json_tree.rs) раскрывает корень и первый уровень. Для отрисовки и дерева доступности она выбирает только видимые строки. Щелчок по стрелке или двойной щелчок по строке переключает ветку. Фоновый фильтр по ключам и значениям показывает совпадения вместе с предками. При очистке фильтра восстанавливается прежнее раскрытие.

До выбора узла стрелки переключают файлы. После выбора ↑ и ↓ перемещаются по строкам, → раскрывает ветку или переходит к первому ребёнку, ← сворачивает ветку или переходит к родителю. Home и End выбирают крайние строки, Enter переключает ветку, Esc снимает выбор. Ctrl+C копирует значение, для контейнера — JSON. В контекстном меню также доступны ключ и путь, например `$.items[3].name`.

## Чтение HTML

[Токенизатор](../../crates/flit-core/src/preview/html.rs) обрабатывает первые 64 КиБ, ограничивает текст десятью тысячами символов и строит тот же `Doc`, что и Markdown. Кодировка определяется по BOM, затем по meta в начале файла и общим декодером. Сводка включает заголовок, язык, кодировку и количество ссылок, изображений, скриптов, таблиц и форм в прочитанной части.

Разметка переводится в заголовки, абзацы, списки, цитаты, код, определения и таблицы. Для colspan резервируются соседние ячейки. Изображения заменяются подписями, адреса ссылок видны в подсказках. Инспектор не исполняет скрипты, не открывает ссылки и не загружает ресурсы страницы. Скрытые элементы, служебные блоки и встроенные объекты пропускаются. MHT и MHTML идут по прежнему пути.

## Остальные текстовые форматы

Для CSV принимаются запятая и точка с запятой, для TSV табуляция. Первая строка становится заголовком. Неровные строки, многострочные поля, таблицы шире 24 столбцов или длиннее 256 строк остаются текстом. Общий предел текстового предпросмотра составляет 64 КиБ входа и 10 тысяч символов. Ссылки из плейлистов не загружаются.

Для неизвестных суффиксов работает системный обработчик, затем для файлов до 500 КиБ проверка на текст и в остальных случаях карточка. Наличие обработчиков и кодеков зависит от системы. Сведения о программах и подписях зависят от содержимого и доступны в базовом виде. Файл только в облаке требует явной загрузки. У элементов внутри архива остаётся приглашение извлечь файл.
