/// SUM_LOOP
pub const SUM_LOOP: &[u32] = &[
    0xe3a00000, // mov	r0, #0
    0xe3a0100a, // mov	r1, #10
    0xe0800001, // add	r0, r0, r1
    0xe2511001, // subs	r1, r1, #1
    0x1afffffc, // bne	0x8 <loop>
    0xef000001, // svc	#0x1
];

/// SHIFTS
pub const SHIFTS: &[u32] = &[
    0xe3a000ff, // mov	r0, #255
    0xe1a01400, // lsl	r1, r0, #8
    0xe1812000, // orr	r2, r1, r0
    0xe1a03222, // lsr	r3, r2, #4
    0xe3e04000, // mvn	r4, #0
    0xe1a05244, // asr	r5, r4, #4
    0xe1a06462, // ror	r6, r2, #8
    0xe3a07001, // mov	r7, #1
    0xe3a08004, // mov	r8, #4
    0xe1a09817, // lsl	r9, r7, r8
    0xef000000, // svc	#0x0
];

/// MEMORY
pub const MEMORY: &[u32] = &[
    0xe3a00c01, // mov	r0, #256
    0xe3a01012, // mov	r1, #18
    0xe5801000, // str	r1, [r0]
    0xe5c01004, // strb	r1, [r0, #0x4]
    0xe5902000, // ldr	r2, [r0]
    0xe5d03004, // ldrb	r3, [r0, #0x4]
    0xe3a06034, // mov	r6, #52
    0xe3866c12, // orr	r6, r6, #4608
    0xe1c060bc, // strh	r6, [r0, #12]
    0xe1d070bc, // ldrh	r7, [r0, #12]
    0xe3a09080, // mov	r9, #128
    0xe5c09010, // strb	r9, [r0, #0x10]
    0xe1d0a1d0, // ldrsb	r10, [r0, #16]
    0xe5b04008, // ldr	r4, [r0, #0x8]!
    0xe4905004, // ldr	r5, [r0], #4
    0xef000000, // svc	#0x0
];

/// STACK
pub const STACK: &[u32] = &[
    0xe3a0dc02, // mov	sp, #512
    0xe3a04004, // mov	r4, #4
    0xe3a05005, // mov	r5, #5
    0xe92d4030, // push	{r4, r5, lr}
    0xe3a04000, // mov	r4, #0
    0xe3a05000, // mov	r5, #0
    0xe8bd4030, // pop	{r4, r5, lr}
    0xef000000, // svc	#0x0
];

/// CALL
pub const CALL: &[u32] = &[
    0xebfffffe, // bl	0x0 <.text>
    0xef000002, // svc	#0x2
    0xe3a00007, // mov	r0, #7
    0xe12fff1e, // bx	lr
];

/// MULTIPLY
pub const MULTIPLY: &[u32] = &[
    0xe3a00007, // mov	r0, #7
    0xe3a01006, // mov	r1, #6
    0xe0020190, // mul	r2, r0, r1
    0xe0232190, // mla	r3, r0, r1, r2
    0xe3e04000, // mvn	r4, #0
    0xe3a05002, // mov	r5, #2
    0xe0876594, // umull	r6, r7, r4, r5
    0xe0c98594, // smull	r8, r9, r4, r5
    0xef000000, // svc	#0x0
];

/// CONDITIONS
pub const CONDITIONS: &[u32] = &[
    0xe3a00005, // mov	r0, #5
    0xe3500005, // cmp	r0, #5
    0x03a01001, // moveq	r1, #1
    0x13a01002, // movne	r1, #2
    0xe3500006, // cmp	r0, #6
    0xb3a02001, // movlt	r2, #1
    0xa3a02002, // movge	r2, #2
    0xef000000, // svc	#0x0
];

/// FLAGS
pub const FLAGS: &[u32] = &[
    0xe3e00000, // mvn	r0, #0
    0xe2901001, // adds	r1, r0, #1
    0xe3a03000, // mov	r3, #0
    0xe2a33000, // adc	r3, r3, #0
    0xe3e04102, // mvn	r4, #-2147483648
    0xe2945001, // adds	r5, r4, #1
    0xef000000, // svc	#0x0
];

/// EXTEND
pub const EXTEND: &[u32] = &[
    0xe3a0007f, // mov	r0, #127
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800881, // orr	r0, r0, #8454144
    0xe3800102, // orr	r0, r0, #-2147483648
    0xe6af1070, // sxtb	r1, r0
    0xe6ef2470, // uxtb	r2, r0, ror #8
    0xe6af3470, // sxtb	r3, r0, ror #8
    0xe6bf4070, // sxth	r4, r0
    0xe6ff5870, // uxth	r5, r0, ror #16
    0xe3a06010, // mov	r6, #16
    0xe6a67070, // sxtab	r7, r6, r0
    0xe6f68870, // uxtah	r8, r6, r0, ror #16
    0xe6cf9070, // uxtb16	r9, r0
    0xe68fa070, // sxtb16	r10, r0
    0xef000000, // svc	#0x0
];

/// REV
pub const REV: &[u32] = &[
    0xe3a00012, // mov	r0, #18
    0xe3800b0d, // orr	r0, r0, #13312
    0xe3800856, // orr	r0, r0, #5636096
    0xe380031e, // orr	r0, r0, #2013265920
    0xe6bf1f30, // rev	r1, r0
    0xe6bf2fb0, // rev16	r2, r0
    0xe3a03080, // mov	r3, #128
    0xe6ff4fb3, // revsh	r4, r3
    0xef000000, // svc	#0x0
];

/// PKH
pub const PKH: &[u32] = &[
    0xe3a00022, // mov	r0, #34
    0xe3800c22, // orr	r0, r0, #8704
    0xe3800811, // orr	r0, r0, #1114112
    0xe3800411, // orr	r0, r0, #285212672
    0xe3a01044, // mov	r1, #68
    0xe3811b11, // orr	r1, r1, #17408
    0xe3811833, // orr	r1, r1, #3342336
    0xe3811433, // orr	r1, r1, #855638016
    0xe6802811, // pkhbt	r2, r0, r1, lsl #16
    0xe6803851, // pkhtb	r3, r0, r1, asr #16
    0xef000000, // svc	#0x0
];

/// SATURATE
pub const SATURATE: &[u32] = &[
    0xe3a00f4b, // mov	r0, #300
    0xe6e81010, // usat	r1, #0x8, r0
    0xe10f9000, // mrs	r9, apsr
    0xe3e03063, // mvn	r3, #99
    0xe6a74013, // ssat	r4, #0x8, r3
    0xe3a050c8, // mov	r5, #200
    0xe6a76015, // ssat	r6, #0x8, r5
    0xe6e87013, // usat	r7, #0x8, r3
    0xef000000, // svc	#0x0
];

/// DSP
pub const DSP: &[u32] = &[
    0xe3a000fe, // mov	r0, #254
    0xe3800cff, // orr	r0, r0, #65280
    0xe3800803, // orr	r0, r0, #196608
    0xe3a01007, // mov	r1, #7
    0xe3811805, // orr	r1, r1, #327680
    0xe1620180, // smulbb	r2, r0, r1
    0xe16301e0, // smultt	r3, r0, r1
    0xe16401c0, // smulbt	r4, r0, r1
    0xe3a05064, // mov	r5, #100
    0xe1065180, // smlabb	r6, r0, r1, r5
    0xe7075110, // smlad	r7, r0, r1, r5
    0xe708f150, // smusd	r8, r0, r1
    0xe3a09001, // mov	r9, #1
    0xe3a0c001, // mov	r12, #1
    0xe3e0a000, // mvn	r10, #0
    0xe3a0b002, // mov	r11, #2
    0xe049cb9a, // umaal	r12, r9, r10, r11
    0xef000000, // svc	#0x0
];

/// EXCLUSIVE
pub const EXCLUSIVE: &[u32] = &[
    0xe3a00c01, // mov	r0, #256
    0xe3a0102a, // mov	r1, #42
    0xe1902f9f, // ldrex	r2, [r0]
    0xe1803f91, // strex	r3, r1, [r0]
    0xe1804f91, // strex	r4, r1, [r0]
    0xe1905f9f, // ldrex	r5, [r0]
    0xf57ff01f, // clrex
    0xe1806f91, // strex	r6, r1, [r0]
    0xe1d07f9f, // ldrexb	r7, [r0]
    0xe1c08f91, // strexb	r8, r1, [r0]
    0xef000000, // svc	#0x0
];

/// SYSTEM
pub const SYSTEM: &[u32] = &[
    0xee1d0f70, // mrc	p15, #0x0, r0, c13, c0, #0x3
    0xee071fba, // mcr	p15, #0x0, r1, c7, c10, #0x5
    0xe3a0220f, // mov	r2, #-268435456
    0xe128f002, // msr	APSR_nzcvq, r2
    0xe10f3000, // mrs	r3, apsr
    0xef000000, // svc	#0x0
];

/// CLZ
pub const CLZ: &[u32] = &[
    0xe3a00010, // mov	r0, #16
    0xe16f1f10, // clz	r1, r0
    0xef000000, // svc	#0x0
];
