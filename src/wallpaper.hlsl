// Vstavané živé tapety. Kreslia sa v polovičnom rozlíšení, preto nemajú tenké ostré čiary.
cbuffer C : register(b0) { float2 res; float t; float unused; };

float4 vs(uint i : SV_VertexID) : SV_Position {
    return float4(i == 2 ? 3 : -1, i == 1 ? 3 : -1, 0, 1);
}

float hash(float2 p) {
    float3 q = frac(p.xyx * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return frac((q.x + q.y) * q.z);
}

// Šum iba v jednom smere. Clony žiary závisia hlavne od x a dvojrozmerný by grafiku zamestnal dvakrát toľko.
float noise(float x, float seed) {
    float i = floor(x), f = x - i;
    return lerp(hash(float2(i, seed)), hash(float2(i + 1, seed)), f * f * (3 - 2 * f));
}

// Šum pol odtieňa, bez neho by na tmavom prechode bolo vidno pásy.
float4 done(float3 c, float2 px) {
    return float4(c + (hash(px + frac(t) * 61) - 0.5) / 255, 1);
}

float hill(float x, float base, float height, float seed) {
    return base + height * (0.30 * sin(x * 2.1 + seed) + 0.14 * sin(x * 5.3 + seed * 2.7) + 0.05 * sin(x * 12.7 + seed * 4.1));
}

float4 aurora(float4 pos : SV_Position) : SV_Target {
    float2 u = float2(pos.x / res.y, pos.y / res.y);
    float3 c = lerp(float3(0.010, 0.016, 0.045), float3(0.030, 0.075, 0.110), u.y);
    float2 cell = floor(u * 90);
    float h = hash(cell);
    float2 d = frac(u * 90) - 0.2 - 0.6 * float2(hash(cell + 7), hash(cell + 19));
    c += step(0.965, h) * smoothstep(0.13, 0.0, length(d)) * (0.45 + 0.3 * sin(t * (0.4 + h) + h * 900));

    for (int i = 0; i < 3; i++) {
        float x = u.x * (0.75 + 0.2 * i) + 4.7 * i;
        float low = 0.60 - 0.13 * i + 0.07 * sin(x * 1.7 + t * 0.045 + 3 * i)
                  + 0.03 * sin(x * 5 + t * 0.10);
        float up = low - u.y;
        float ray = 0.45 + 0.55 * noise(x * 15 + t * (0.16 - 0.10 * i), 8 * i) * (0.7 + 0.3 * sin(x * 6 - t * 0.23));
        float tall = 0.16 + 0.22 * noise(x * 2.2 - t * 0.03, 5 * i + 1);
        float light = smoothstep(-0.035, 0.03, up) * exp(-max(up, 0) / tall) * ray;
        light *= smoothstep(0.25, 0.75, noise(x * 1.1 - t * 0.02, 9 + 3 * i));
        c += light * lerp(float3(0.07, 0.62, 0.40), float3(0.38, 0.17, 0.62), saturate(up / 0.34)) * (0.75 - 0.14 * i);
    }
    float far = hill(u.x, 0.86, 0.12, 3), near = hill(u.x * 1.3, 0.95, 0.14, 11);
    c = lerp(c, float3(0.012, 0.030, 0.045), smoothstep(far - 0.002, far + 0.002, u.y));
    c = lerp(c, float3(0.006, 0.014, 0.022), smoothstep(near - 0.002, near + 0.002, u.y));
    return done(c, pos.xy);
}

float4 snow(float4 pos : SV_Position) : SV_Target {
    float2 u = float2(pos.x / res.y, pos.y / res.y);
    float3 c = lerp(float3(0.055, 0.085, 0.165), float3(0.300, 0.320, 0.430), pow(saturate(u.y * 1.15), 1.5));
    for (int i = 0; i < 4; i++) {
        float y = hill(u.x * (1 + 0.35 * i), 0.66 + 0.10 * i, 0.20 - 0.03 * i, 2.7 + 5.3 * i);
        float3 ground = lerp(float3(0.215, 0.245, 0.350), float3(0.075, 0.100, 0.170), i / 3.0);
        c = lerp(c, ground + 0.05 * smoothstep(0.07, 0, u.y - y), smoothstep(y - 0.002, y + 0.002, u.y));
    }
    for (int j = 0; j < 6; j++) {
        float size = 15 - 2.1 * j;
        float2 p = u * size;
        p.y -= t * (0.32 + 0.05 * j);
        p.x += 0.35 * sin(t * 0.22 + j * 1.9) + t * 0.05 + 31 * j;
        float2 cell = floor(p);
        float h = hash(cell + 57 * j);
        float2 at = 0.25 + 0.5 * float2(hash(cell + 3.1), hash(cell + 8.7));
        at.x += 0.12 * sin(t * (0.5 + h) + 40 * h);
        float r = 0.035 + 0.045 * h;
        c += step(0.45, h) * smoothstep(r, r * 0.25, length(frac(p) - at)) * (0.22 + 0.09 * j);
    }
    return done(c, pos.xy);
}

float4 waves(float4 pos : SV_Position) : SV_Target {
    float2 u = float2(pos.x / res.y, pos.y / res.y);
    float3 c = lerp(float3(0.045, 0.040, 0.115), float3(0.210, 0.085, 0.200), u.y);
    for (int i = 0; i < 6; i++) {
        float f = i / 5.0;
        float y = 0.26 + 0.125 * i + 0.055 * sin(u.x * (2.1 + 0.4 * i) + t * (0.09 + 0.02 * i) + 2.4 * i)
                + 0.030 * sin(u.x * (4.7 - 0.5 * i) - t * 0.13 + 1.3 * i);
        float3 body = lerp(float3(0.250, 0.110, 0.300), float3(0.035, 0.150, 0.225), f);
        float in_ = u.y - y;
        float shade = 0.55 + 0.75 * exp(-max(in_, 0) * 9);
        // Tieň vyššej vlny na nižšej dodá hĺbku.
        c *= 1 - 0.35 * exp(-max(-in_, 0) * 26) * step(in_, 0);
        c = lerp(c, body * shade, smoothstep(-0.0015, 0.0015, in_));
    }
    return done(c, pos.xy);
}
