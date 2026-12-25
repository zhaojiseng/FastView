cbuffer QuadCB : register(b0) {
    float4 dst_rect;     // x, y, w, h in window pixels
    float4 win_size;     // win_w, win_h, corner_radius, border_width
    float4 src_uv;       // u0, v0, uw, vh
    float4 fill_color;   // rgba (straight)
    float4 border_color; // rgba (straight)
    float4 params;       // x=opacity, y=is_hdr, z=rotation(0..3), w=unused
};

Texture2D<float4> tex0 : register(t0);
SamplerState sam0 : register(s0);

struct VSOut {
    float4 pos      : SV_POSITION;
    float2 local_px : TEXCOORD0;
    float2 uv       : TEXCOORD1;
};

VSOut vs_quad(uint vid : SV_VertexID) {
    static const float2 CORNERS[4] = {
        float2(0.0, 0.0),
        float2(1.0, 0.0),
        float2(0.0, 1.0),
        float2(1.0, 1.0),
    };
    float2 c = CORNERS[vid];
    float2 px = dst_rect.xy + c * dst_rect.zw;
    float2 ndc = float2(
        (px.x / max(win_size.x, 1.0)) * 2.0 - 1.0,
        1.0 - (px.y / max(win_size.y, 1.0)) * 2.0
    );
    VSOut o;
    o.pos = float4(ndc, 0.0, 1.0);
    o.local_px = c * dst_rect.zw;
    o.uv = c;
    return o;
}

float sd_rounded_box(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float4 premul(float3 rgb, float a) {
    float ca = saturate(a);
    return float4(rgb * ca, ca);
}

float4 ps_panel(VSOut i) : SV_TARGET {
    float2 half_size = dst_rect.zw * 0.5;
    float2 p = i.local_px - half_size;
    float r = min(win_size.z, min(half_size.x, half_size.y));
    float d = sd_rounded_box(p, half_size, r);

    float aa = 1.0;
    float shape_a = saturate(0.5 - d / aa);
    float bw = max(win_size.w, 0.0);
    float border_mask = (bw > 0.01) ? saturate(1.0 - smoothstep(-bw - 0.5, -bw + 0.5, -d)) : 0.0;
    // Inner border band: d in [-bw, 0]
    float inside_inner = saturate(0.5 - (d + bw) / aa);
    float ring = saturate(shape_a - inside_inner);

    float4 base = premul(fill_color.rgb, fill_color.a * shape_a);
    float4 rim = premul(border_color.rgb, border_color.a * ring);
    float4 out_c = rim + base * (1.0 - rim.a);
    return out_c * saturate(params.x);
}

float2 apply_rotation(float2 uv, float rot) {
    int r = (int)round(rot);
    if (r == 1) return float2(uv.y, 1.0 - uv.x);
    if (r == 2) return float2(1.0 - uv.x, 1.0 - uv.y);
    if (r == 3) return float2(1.0 - uv.y, uv.x);
    return uv;
}

float4 ps_tile(VSOut i) : SV_TARGET {
    float2 half_size = dst_rect.zw * 0.5;
    float2 p = i.local_px - half_size;
    float r = min(win_size.z, min(half_size.x, half_size.y));
    float d = sd_rounded_box(p, half_size, r);

    float aa = 1.0;
    float shape_a = saturate(0.5 - d / aa);
    float bw = max(win_size.w, 0.0);
    float inside_inner = saturate(0.5 - (d + bw) / aa);
    float ring = saturate(shape_a - inside_inner);

    float2 sample_uv = src_uv.xy + i.uv * src_uv.zw;
    sample_uv = apply_rotation(sample_uv, params.z);
    float3 rgb = tex0.Sample(sam0, sample_uv).rgb;

    if (params.y > 0.5) {
        // scRGB FP16 HDR -> SDR soft tone map + gamma
        float3 hdr = max(rgb, 0.0);
        float3 mapped = hdr / (1.0 + hdr * 0.25);
        rgb = pow(saturate(mapped), 1.0 / 2.2);
    }

    float4 base = premul(rgb, shape_a * fill_color.a);
    float4 rim = premul(border_color.rgb, border_color.a * ring);
    float4 out_c = rim + base * (1.0 - rim.a);
    return out_c * saturate(params.x);
}

float4 ps_solid_sdf(VSOut i) : SV_TARGET {
    float2 half_size = dst_rect.zw * 0.5;
    float2 p = i.local_px - half_size;
    float r = min(win_size.z, min(half_size.x, half_size.y));
    float d = sd_rounded_box(p, half_size, r);

    float aa = 1.0;
    float shape_a = saturate(0.5 - d / aa);
    float bw = max(win_size.w, 0.0);
    float inside_inner = saturate(0.5 - (d + bw) / aa);
    float ring = (bw > 0.01) ? saturate(shape_a - inside_inner) : 0.0;

    float4 base = premul(fill_color.rgb, fill_color.a * shape_a);
    float4 rim = premul(border_color.rgb, border_color.a * ring);
    float4 out_c = rim + base * (1.0 - rim.a);
    return out_c * saturate(params.x);
}

float4 ps_hud_tex(VSOut i) : SV_TARGET {
    float4 c = tex0.Sample(sam0, i.uv);
    return c * saturate(params.x);
}
