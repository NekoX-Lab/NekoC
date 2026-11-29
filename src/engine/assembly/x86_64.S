// Baseline x86-64/SSE2. No external calls, executable allocation, or Rust layout.
// rbx = Context, r12 = source PC, r13 = Instruction,
// r14 = expression cursor, r15 = postfix stack top (next free element).
// All other used registers are volatile in both Win64 and SysV.
.text
.p2align 4
.globl nekoc_assembly_run
.if {windows}
    .def nekoc_assembly_run; .scl 2; .type 32; .endef
    .seh_proc nekoc_assembly_run
.else
    .hidden nekoc_assembly_run
    .type nekoc_assembly_run,@function
.endif
nekoc_assembly_run:
.if !{windows}
    .cfi_startproc
.endif
    push rbx
.if {windows}
    .seh_pushreg rbx
.else
    .cfi_def_cfa_offset 16
    .cfi_offset rbx,-16
.endif
    push r12
.if {windows}
    .seh_pushreg r12
.else
    .cfi_def_cfa_offset 24
    .cfi_offset r12,-24
.endif
    push r13
.if {windows}
    .seh_pushreg r13
.else
    .cfi_def_cfa_offset 32
    .cfi_offset r13,-32
.endif
    push r14
.if {windows}
    .seh_pushreg r14
.else
    .cfi_def_cfa_offset 40
    .cfi_offset r14,-40
.endif
    push r15
.if {windows}
    .seh_pushreg r15
    .seh_endprologue
    mov rbx,rcx
.else
    .cfi_def_cfa_offset 48
    .cfi_offset r15,-48
    mov rbx,rdi
.endif
    mov r12,qword ptr [rbx+{context_pc}]

.Lnekoc_statement:
    cmp r12,qword ptr [rbx+{context_end}]
    jae .Lnekoc_region_end
    cmp qword ptr [rbx+{context_fuel}],0
    je .Lnekoc_fuel
    imul r13,r12,{instruction_size}
    add r13,qword ptr [rbx+{context_instructions}]
    mov rax,qword ptr [r13+{instruction_kind}]
    test rax,rax
    je .Lnekoc_unsupported
    cmp rax,{last_statement}
    ja .Lnekoc_unsupported
    cmp rax,5
    je .Lnekoc_jump
    mov r14,qword ptr [r13+{instruction_start}]
    imul r14,r14,{expression_size}
    add r14,qword ptr [rbx+{context_expressions}]
    mov r11,qword ptr [r13+{instruction_end}]
    imul r11,r11,{expression_size}
    add r11,qword ptr [rbx+{context_expressions}]
    mov r15,qword ptr [rbx+{context_stack}]

.Lnekoc_expression:
    cmp r14,r11
    jae .Lnekoc_expression_done
    mov rax,qword ptr [r14+{expression_kind}]
    cmp rax,{last_expression}
    ja .Lnekoc_unsupported
    lea rcx,[rip+.Lnekoc_expression_table]
    movsxd rdx,dword ptr [rcx+rax*4]
    add rcx,rdx
    jmp rcx

.Lnekoc_constant:
    mov rdx,qword ptr [r14+{expression_payload}]
    mov qword ptr [r15],rdx
    add r15,8
    jmp .Lnekoc_expression_complete
.Lnekoc_global:
    mov rdx,qword ptr [r14+{expression_payload}]
    mov rcx,qword ptr [rbx+{context_globals}]
    movsd xmm0,qword ptr [rcx+rdx*8]
    jmp .Lnekoc_push
.Lnekoc_local:
    mov rdx,qword ptr [r14+{expression_payload}]
    mov rcx,qword ptr [rbx+{context_locals}]
    movsd xmm0,qword ptr [rcx+rdx*8]
.Lnekoc_push:
    movsd qword ptr [r15],xmm0
    add r15,8
    jmp .Lnekoc_expression_complete

// Binary operands are evaluated in source order: left below right on stack.
.Lnekoc_binary:
    sub r15,8
    movsd xmm1,qword ptr [r15]
    movsd xmm0,qword ptr [r15-8]
    lea rcx,[rip+.Lnekoc_binary_table]
    sub rax,3
    movsxd rdx,dword ptr [rcx+rax*4]
    add rcx,rdx
    jmp rcx
.Lnekoc_add:
    addsd xmm0,xmm1
    jmp .Lnekoc_replace
.Lnekoc_sub:
    subsd xmm0,xmm1
    jmp .Lnekoc_replace
.Lnekoc_mul:
    mulsd xmm0,xmm1
    jmp .Lnekoc_replace
.Lnekoc_div:
    divsd xmm0,xmm1
    jmp .Lnekoc_replace
.Lnekoc_eq:
    ucomisd xmm0,xmm1
    sete al
    setnp dl
    and al,dl
    jmp .Lnekoc_boolean
.Lnekoc_ne:
    ucomisd xmm0,xmm1
    setne al
    setp dl
    or al,dl
    jmp .Lnekoc_boolean
.Lnekoc_lt:
    ucomisd xmm0,xmm1
    setb al
    setnp dl
    and al,dl
    jmp .Lnekoc_boolean
.Lnekoc_le:
    ucomisd xmm0,xmm1
    setbe al
    setnp dl
    and al,dl
    jmp .Lnekoc_boolean
.Lnekoc_gt:
    ucomisd xmm0,xmm1
    seta al
    jmp .Lnekoc_boolean
.Lnekoc_ge:
    ucomisd xmm0,xmm1
    setae al
    jmp .Lnekoc_boolean
.Lnekoc_and:
    xorpd xmm2,xmm2
    ucomisd xmm0,xmm2
    setne al
    ucomisd xmm1,xmm2
    setne dl
    and al,dl
    jmp .Lnekoc_boolean
.Lnekoc_or:
    xorpd xmm2,xmm2
    ucomisd xmm0,xmm2
    setne al
    ucomisd xmm1,xmm2
    setne dl
    or al,dl
    jmp .Lnekoc_boolean

.Lnekoc_neg:
    // A sign-bit flip preserves signed zero and NaN payloads.
    mov rdx,qword ptr [r15-8]
    btc rdx,63
    mov qword ptr [r15-8],rdx
    jmp .Lnekoc_expression_complete
.Lnekoc_not:
    movsd xmm0,qword ptr [r15-8]
    xorpd xmm2,xmm2
    ucomisd xmm0,xmm2
    // ZF is set for either zero or unordered, exactly !truth(value).
    sete al
    jmp .Lnekoc_boolean
.Lnekoc_abs:
    mov rdx,qword ptr [r15-8]
    btr rdx,63
    mov qword ptr [r15-8],rdx
    jmp .Lnekoc_expression_complete
.Lnekoc_sqrt:
    movsd xmm0,qword ptr [r15-8]
    sqrtsd xmm0,xmm0
    jmp .Lnekoc_replace
.Lnekoc_truth:
    movsd xmm0,qword ptr [r15-8]
    xorpd xmm2,xmm2
    ucomisd xmm0,xmm2
    // Unordered has ZF=1, so NaN and both zeros are false.
    setne al
.Lnekoc_boolean:
    movzx eax,al
    cvtsi2sd xmm0,eax
.Lnekoc_replace:
    movsd qword ptr [r15-8],xmm0
.Lnekoc_expression_complete:
    inc qword ptr [rbx+{context_expression_ops}]
    add r14,{expression_size}
    jmp .Lnekoc_expression

.Lnekoc_expression_done:
    movsd xmm0,qword ptr [r15-8]
    mov rax,qword ptr [r13+{instruction_kind}]
    cmp rax,6
    je .Lnekoc_branch
    mov rdx,qword ptr [r13+{instruction_target}]
    cmp rax,3
    jb .Lnekoc_global_destination
    mov rcx,qword ptr [rbx+{context_locals}]
    jmp .Lnekoc_destination
.Lnekoc_global_destination:
    mov rcx,qword ptr [rbx+{context_globals}]
.Lnekoc_destination:
    // Even kinds are CHANGE. Preserve old + (expression * factor) exactly.
    test al,1
    jne .Lnekoc_store
    mulsd xmm0,qword ptr [r13+{instruction_factor}]
    movsd xmm1,qword ptr [rcx+rdx*8]
    addsd xmm1,xmm0
    movsd xmm0,xmm1
.Lnekoc_store:
    movsd qword ptr [rcx+rdx*8],xmm0
    mov r8,qword ptr [rbx+{context_counts}]
    inc qword ptr [r8+rax*8]
    inc qword ptr [rbx+{context_executed}]
    dec qword ptr [rbx+{context_fuel}]
    inc r12
    jmp .Lnekoc_statement

.Lnekoc_branch:
    inc r12
    xorpd xmm2,xmm2
    ucomisd xmm0,xmm2
    jne .Lnekoc_control_complete
    // Branch skips to its target only when the expression is false.
    mov r12,qword ptr [r13+{instruction_target}]
    jmp .Lnekoc_control_complete
.Lnekoc_jump:
    mov r12,qword ptr [r13+{instruction_target}]
.Lnekoc_control_complete:
    mov r8,qword ptr [rbx+{context_counts}]
    inc qword ptr [r8+rax*8]
    inc qword ptr [rbx+{context_executed}]
    dec qword ptr [rbx+{context_fuel}]
    mov eax,{control}
    jmp .Lnekoc_exit
.Lnekoc_region_end:
    mov eax,{region_end}
    jmp .Lnekoc_exit
.Lnekoc_fuel:
    mov eax,{fuel}
    jmp .Lnekoc_exit
.Lnekoc_unsupported:
    mov eax,{unsupported}
.Lnekoc_exit:
    mov qword ptr [rbx+{context_pc}],r12
    mov qword ptr [rbx+{context_exit}],rax
    pop r15
.if !{windows}
    .cfi_restore r15
    .cfi_def_cfa_offset 40
.endif
    pop r14
.if !{windows}
    .cfi_restore r14
    .cfi_def_cfa_offset 32
.endif
    pop r13
.if !{windows}
    .cfi_restore r13
    .cfi_def_cfa_offset 24
.endif
    pop r12
.if !{windows}
    .cfi_restore r12
    .cfi_def_cfa_offset 16
.endif
    pop rbx
.if !{windows}
    .cfi_restore rbx
    .cfi_def_cfa_offset 8
.endif
    ret
.if {windows}
    .seh_endproc
.else
    .cfi_endproc
    .size nekoc_assembly_run,.-nekoc_assembly_run
.endif

.p2align 2
.Lnekoc_expression_table:
    .long .Lnekoc_constant-.Lnekoc_expression_table
    .long .Lnekoc_global-.Lnekoc_expression_table
    .long .Lnekoc_local-.Lnekoc_expression_table
    .rept 12
    .long .Lnekoc_binary-.Lnekoc_expression_table
    .endr
    .long .Lnekoc_neg-.Lnekoc_expression_table
    .long .Lnekoc_not-.Lnekoc_expression_table
    .long .Lnekoc_abs-.Lnekoc_expression_table
    .long .Lnekoc_sqrt-.Lnekoc_expression_table
    .long .Lnekoc_truth-.Lnekoc_expression_table
.Lnekoc_binary_table:
    .long .Lnekoc_add-.Lnekoc_binary_table
    .long .Lnekoc_sub-.Lnekoc_binary_table
    .long .Lnekoc_mul-.Lnekoc_binary_table
    .long .Lnekoc_div-.Lnekoc_binary_table
    .long .Lnekoc_eq-.Lnekoc_binary_table
    .long .Lnekoc_ne-.Lnekoc_binary_table
    .long .Lnekoc_lt-.Lnekoc_binary_table
    .long .Lnekoc_le-.Lnekoc_binary_table
    .long .Lnekoc_gt-.Lnekoc_binary_table
    .long .Lnekoc_ge-.Lnekoc_binary_table
    .long .Lnekoc_and-.Lnekoc_binary_table
    .long .Lnekoc_or-.Lnekoc_binary_table
