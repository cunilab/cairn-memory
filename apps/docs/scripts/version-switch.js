// The version list on top of every page. scripts/build_docs_versions.py adds this one file to all
// releases, so released docs get new versions in their list without a change to their text.
{
  const { src, dataset } = document.currentScript;
  const root = new URL('.', src);

  // The same page in the other release, else the closest folder above it that exists there.
  // The address is read when it is needed: these docs change pages without a reload.
  function address({ folder, pages }) {
    let route = location.pathname.slice(`${root.pathname}${dataset.folder}/`.length);
    while (route && !pages.includes(route)) route = route.replace(/[^/]*\/?$/, '');
    return `${root.pathname}${folder}/${route}`;
  }

  async function show() {
    const versions = await (await fetch(new URL('versions.json', root))).json();
    const latest = versions[0];
    const bar = document.createElement('div');
    const view = bar.attachShadow({ mode: 'open' });
    view.innerHTML = `<style>
      nav { position: absolute; inset: 0 0 auto; height: 2.75rem; box-sizing: border-box; display: flex;
        align-items: center; justify-content: center; gap: .25rem .75rem; padding: 0 1rem; font-size: .875rem;
        color: var(--color-fd-foreground); background: var(--color-fd-muted);
        border-bottom: 1px solid var(--color-fd-border); }
      @media (min-width: 48rem) { nav { position: fixed; z-index: 40; } }
      select { height: 2rem; margin-left: .375rem; padding: 0 .375rem; font: inherit; font-weight: 600;
        color: inherit; background: var(--color-fd-background); border: 1px solid var(--color-fd-border);
        border-radius: .375rem; }
      a { color: var(--color-fd-primary); }
      :focus-visible { outline: 2px solid var(--color-fd-ring); outline-offset: 2px; }
      </style><nav aria-label="Version"><label>Version <select></select></label></nav>`;
    const select = view.querySelector('select');
    for (const { version } of versions) {
      select.add(new Option(version === latest.version ? `${version} (latest)` : version, version,
        false, version === dataset.version));
    }
    select.onchange = () => location.assign(address(versions[select.selectedIndex]));
    // Coming back with the browser's Back button must show this page's version again.
    addEventListener('pageshow', () => { select.value = dataset.version; });
    if (dataset.version !== latest.version) {
      const link = document.createElement('a');
      link.textContent = `Read the docs for ${latest.version}`;
      link.href = address(latest);
      link.onpointerdown = link.onfocus = () => { link.href = address(latest); };
      view.querySelector('nav').append(link);
    }
    document.body.prepend(bar);
  }

  // After the page has started, so React finds the body it expects.
  addEventListener('load', show);
}
