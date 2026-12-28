(() => {
    "use strict";
    const {vars, request, response, scripts} = JSON.parse(input);
    const changes = Object.create(null);
    const logs = [];
    function fields(rows, insensitive) {
        const key = name => insensitive ? name.trim().toLowerCase() : name;
        return {
            get(name) {
                return rows.find(row => row.on && key(row.name) === key(name))?.value;
            },
            set(name, value) {
                name = String(name);
                for (let i = rows.length - 1; i >= 0; i--) {
                    if (key(rows[i].name) === key(name)) rows.splice(i, 1);
                }
                rows.push({name, value: String(value), on: true});
            }
        };
    }
    const rt = {
        uuid,
        env: {
            get: name => Object.hasOwn(vars, name) ? vars[name] : undefined,
            set(name, value) {
                Object.defineProperty(vars, name, {value: String(value), configurable: true});
                changes[name] = String(value);
            }
        },
        request: {
            method: request.method, url: request.url,
            headers: fields(request.headers, true), params: fields(request.params, false)
        },
        response: response && {
            status: response.status,
            header: name => response.headers.find(([k]) => k.toLowerCase() === name.toLowerCase())?.[1],
            text: () => response.body,
            json: () => JSON.parse(response.body)
        },
        test(name, check) {
            try {
                if (check() === false) throw Error("failed");
            } catch (error) {
                throw Error(name + ": " + error.message);
            }
            logs.push("✓ " + name);
        },
        expect: value => ({
            toEqual(expected) {
                if (JSON.stringify(value) !== JSON.stringify(expected)) throw Error("values differ");
            }
        })
    };
    const console = {log: (...args) => logs.push(args.map(String).join(" "))};
    for (const source of scripts) {
        const result = new Function("rt", "console", '"use strict";\n' + source)(rt, console);
        if (result?.then) throw Error("async scripts are unsupported");
    }
    return JSON.stringify({changes, logs, headers: request.headers, params: request.params});
})()
