/// A plain local chat page for Practice mode and tests. It is not a copy of Venice's design.
enum PracticeSite {
    static let html = """
    <!doctype html><html lang="en"><meta charset="utf-8"><title>Practice page</title>
    <style>
    :root{color-scheme:light dark}*{box-sizing:border-box}
    body{margin:0;height:100vh;display:flex;flex-direction:column;font:15px/1.55 -apple-system,system-ui,sans-serif}
    main{flex:1;overflow:auto;padding:32px;max-width:720px;width:100%}
    h1{font-size:22px;margin:0 0 4px}.sub{opacity:.65;margin:0 0 28px}
    .me{margin:18px 0 18px 60px;padding:10px 14px;border-radius:14px;background:color-mix(in srgb,currentColor 10%,transparent);white-space:pre-wrap}
    .it{margin:18px 60px 18px 0}pre{padding:14px;border-radius:10px;overflow:auto;background:color-mix(in srgb,currentColor 7%,transparent);font:12.5px/1.5 ui-monospace,monospace;max-height:320px}
    form{display:flex;gap:10px;padding:16px 32px 24px;max-width:720px;width:100%}textarea{flex:1;min-height:64px;font:inherit;padding:10px;border-radius:10px;border:1px solid color-mix(in srgb,currentColor 30%,transparent);background:transparent;color:inherit}
    button{font:inherit;padding:8px 16px;border-radius:10px;border:1px solid color-mix(in srgb,currentColor 30%,transparent);background:transparent;color:inherit}
    </style>
    <main id="log"><h1>Practice page</h1><p class="sub">This stands in for Venice's site. Nothing you type here leaves your Mac.</p></main>
    <form id="f"><textarea id="box" aria-label="Message" placeholder="Message"></textarea><button>Send</button></form>
    <script>
    const log=document.getElementById("log"),box=document.getElementById("box");
    const page=fixed=>`<!doctype html>
    <html lang="en">
    <head>
      <meta charset="utf-8">
      <title>Tide clock</title>
      <style>
        body { font: 18px/1.5 system-ui; margin: 0; min-height: 100vh; display: grid; place-items: center; background: #0d2b3a; color: #eef6f8 }
        main { width: min(26rem, 90vw); text-align: center }
        output { display: block; font-size: 3.5rem; font-weight: 700 }
        button { font: inherit; padding: .6rem 1.4rem; border: 0; border-radius: 99px; background: #ffc466; color: #2a1a00 }
      </style>
    </head>
    <body>
      <main>
        <h1>Tide clock</h1>
        <output id="t">0</output>
        <p>hours to high tide</p>
        <button id="b">Next tide</button>
      </main>
      <script>
        let hours = 0;
        document.getElementById("b").onclick = () => {
          hours = (hours + 6) % 12;
          document.getElementById("${fixed?"t":"tide"}").textContent = hours;
        };
      <\\/script>
    </body>
    </html>`;
    document.getElementById("f").onsubmit=e=>{e.preventDefault();const t=box.value.trim();if(!t)return;box.value="";
      const me=document.createElement("div");me.className="me";me.textContent=t;log.append(me);
      const it=document.createElement("div");it.className="it";const code=page(/check|fail|fix|repair/i.test(t));
      it.innerHTML="<p>Here is the page.</p><pre></pre><button type=button class=copy>Copy code</button>";it.querySelector("pre").textContent=code;
      it.querySelector(".copy").onclick=()=>{const r=document.createRange();r.selectNodeContents(it.querySelector("pre"));const s=getSelection();s.removeAllRanges();s.addRange(r);document.execCommand("copy");s.removeAllRanges()};
      log.append(it);log.scrollTop=log.scrollHeight};
    </script></html>
    """
}
