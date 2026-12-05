# Com-X

Aidoku source for [com-x.life](https://com-x.life): Russian translations of comics, manga, manhwa and manhua.

## Access

The site puts every page except its RSS feed behind a browser check
(a JavaScript proof-of-work challenge that sets the `__guard_trust` cookie).
The source does not try to solve it. Instead:

1. Open the source settings and tap **Войти через сайт**.
2. Wait for com-x.life to load in the built-in browser (the check passes on its own).
   Optionally log in to a Com-X account in the same window.
3. Close the window.

The cookies from that window are stored under the `login` key and sent with every
request. No User-Agent is set by the source, so Aidoku sends its WebView User-Agent,
which the guard cookie is bound to (together with the IP address).

Without the check only the **Новое** listing works (from `/rss.xml`); everything
else fails with «Откройте Настройки источника → Войти через сайт».
An account is not needed for reading (checked on several titles, December 2026);
pages that DLE reports as unavailable ask the user to log in to an account.

## Structure

- Catalog: `POST /comix-read/page/N/` with DLE sort fields (`dlenewssortby`).
- Filters: `POST /ComicList/g=…/t=…/st=…/p.cat=…/y[from]=…/y[to]=…/page/N/`,
  options read from `window.__XFILTER__`.
- Search: `GET /search/{query}/page/N/`.
- Title page `/{id}-{slug}.html`: chapters in `window.__DATA__.chapters`.
- Reader `/reader/{newsId}/{chapterId}`: `window.__DATA__` holds `host`, `host_ru`
  and `images`; pages are `https://{host}/comix/{image}`.
- Images are served by `img.com-x.life` and `rus.com-x.life` (for Russia, selectable
  in settings) without cookies; `Referer: https://com-x.life/` is sent anyway.
