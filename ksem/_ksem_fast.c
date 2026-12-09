#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

/*
 * _ksem_fast.c — Deterministic Earley recognizer + reachable SPPF DAG extractor
 * for ksem/ksem.py. Grammar tables are passed from Python at module import time,
 * so ksem.py remains the single source of truth for all grammar rules.
 */

#define MAX_SYMS   64
#define MAX_RULES  256
#define MAX_RHS    5
#define MAX_LEN    64
#define MAX_TOK_AT 16

static int g_ready = 0;
static int g_num_syms = 0;
static int g_num_rules = 0;
static uint64_t g_nonterm_mask = 0;
static uint64_t g_nullable_mask = 0;
static int g_elems_sym = -1;
static int g_args_sym = -1;

static int g_lhs[MAX_RULES];
static int g_rlen[MAX_RULES];
static int g_rhs[MAX_RULES][MAX_RHS];
static uint64_t g_req[MAX_RULES];

static int g_by_lhs[MAX_SYMS][MAX_RULES];
static int g_by_lhs_cnt[MAX_SYMS];

typedef struct {
    int32_t next;
    int16_t m;
    int16_t sym;
    int16_t stem_idx; /* -1 for nonterminal (sym, m, k); >=0 for terminal stem at lat[m][stem_idx] */
} BPEdge;

typedef struct {
    int16_t k;
    int16_t ri;
    int16_t dot;
    int16_t org;
    int32_t bp_head;
    int32_t bp_tail;
} ItemNode;

typedef struct {
    int32_t item_id;
    int32_t next;
} WaitNode;

/* Reusable buffers across calls (single-threaded per worker process) */
static int32_t *g_slot_table = NULL; /* size: (MAX_LEN + 1) * slot_stride */
static int g_slot_stride = 0;

static ItemNode *g_items = NULL;
static int g_items_cap = 0;
static int g_items_len = 0;

static BPEdge *g_bps = NULL;
static int g_bps_cap = 0;
static int g_bps_len = 0;

static WaitNode *g_waits = NULL;
static int g_waits_cap = 0;
static int g_waits_len = 0;

static int32_t g_wait_head[MAX_LEN + 1][MAX_SYMS];
static int32_t g_wait_tail[MAX_LEN + 1][MAX_SYMS];

static int32_t *g_pos_agenda = NULL;
static int g_pos_agenda_cap = 0;

static int32_t *g_sym_map = NULL; /* size: MAX_SYMS * (MAX_LEN + 1) * (MAX_LEN + 1) */

static int ensure_buffers(void) {
    int stride = g_num_rules * (MAX_RHS + 1) * (MAX_LEN + 1);
    if (stride <= 0) return -1;
    if (!g_slot_table || g_slot_stride != stride) {
        free(g_slot_table);
        size_t total = (size_t)(MAX_LEN + 1) * (size_t)stride;
        g_slot_table = (int32_t *)malloc(total * sizeof(int32_t));
        if (!g_slot_table) return -1;
        memset(g_slot_table, -1, total * sizeof(int32_t));
        g_slot_stride = stride;
    }
    if (!g_sym_map) {
        size_t sm_total = (size_t)MAX_SYMS * (MAX_LEN + 1) * (MAX_LEN + 1);
        g_sym_map = (int32_t *)malloc(sm_total * sizeof(int32_t));
        if (!g_sym_map) return -1;
        memset(g_sym_map, -1, sm_total * sizeof(int32_t));
    }
    if (!g_items) {
        g_items_cap = 8192;
        g_items = (ItemNode *)malloc((size_t)g_items_cap * sizeof(ItemNode));
        if (!g_items) return -1;
    }
    if (!g_bps) {
        g_bps_cap = 32768;
        g_bps = (BPEdge *)malloc((size_t)g_bps_cap * sizeof(BPEdge));
        if (!g_bps) return -1;
    }
    if (!g_waits) {
        g_waits_cap = 16384;
        g_waits = (WaitNode *)malloc((size_t)g_waits_cap * sizeof(WaitNode));
        if (!g_waits) return -1;
    }
    if (!g_pos_agenda) {
        g_pos_agenda_cap = 8192;
        g_pos_agenda = (int32_t *)malloc((size_t)g_pos_agenda_cap * sizeof(int32_t));
        if (!g_pos_agenda) return -1;
    }
    return 0;
}

static inline int item_code(int ri, int dot, int org) {
    return ((ri * (MAX_RHS + 1) + dot) * (MAX_LEN + 1)) + org;
}

static inline int32_t get_slot(int k, int ri, int dot, int org) {
    return g_slot_table[k * g_slot_stride + item_code(ri, dot, org)];
}

static inline void set_slot(int k, int ri, int dot, int org, int32_t val) {
    g_slot_table[k * g_slot_stride + item_code(ri, dot, org)] = val;
}

static int add_wait(int k, int sym, int32_t item_id) {
    if (g_waits_len >= g_waits_cap) {
        int ncap = g_waits_cap * 2;
        WaitNode *nw = (WaitNode *)realloc(g_waits, (size_t)ncap * sizeof(WaitNode));
        if (!nw) return -1;
        g_waits = nw;
        g_waits_cap = ncap;
    }
    int32_t wid = g_waits_len++;
    g_waits[wid].item_id = item_id;
    g_waits[wid].next = -1;
    if (g_wait_tail[k][sym] == -1) {
        g_wait_head[k][sym] = g_wait_tail[k][sym] = wid;
    } else {
        g_waits[g_wait_tail[k][sym]].next = wid;
        g_wait_tail[k][sym] = wid;
    }
    return 0;
}

static int add_bp(int32_t item_id, int16_t m, int16_t sym, int16_t stem_idx) {
    int32_t cur = g_items[item_id].bp_head;
    while (cur != -1) {
        BPEdge *e = &g_bps[cur];
        if (e->m == m && e->sym == sym && e->stem_idx == stem_idx) {
            return 0; /* already recorded */
        }
        cur = e->next;
    }
    if (g_bps_len >= g_bps_cap) {
        int ncap = g_bps_cap * 2;
        BPEdge *nb = (BPEdge *)realloc(g_bps, (size_t)ncap * sizeof(BPEdge));
        if (!nb) return -1;
        g_bps = nb;
        g_bps_cap = ncap;
    }
    int32_t bid = g_bps_len++;
    g_bps[bid].next = -1;
    g_bps[bid].m = m;
    g_bps[bid].sym = sym;
    g_bps[bid].stem_idx = stem_idx;
    if (g_items[item_id].bp_tail == -1) {
        g_items[item_id].bp_head = g_items[item_id].bp_tail = bid;
    } else {
        g_bps[g_items[item_id].bp_tail].next = bid;
        g_items[item_id].bp_tail = bid;
    }
    return 0;
}

static int32_t add_item(
    int k, int ri, int dot, int org,
    int has_bp, int16_t bp_m, int16_t bp_sym, int16_t bp_stem_idx,
    int push_agenda, int *agenda_len
) {
    int32_t id = get_slot(k, ri, dot, org);
    if (id == -1) {
        if (g_items_len >= g_items_cap) {
            int ncap = g_items_cap * 2;
            ItemNode *ni = (ItemNode *)realloc(g_items, (size_t)ncap * sizeof(ItemNode));
            if (!ni) return -1;
            g_items = ni;
            g_items_cap = ncap;
        }
        id = g_items_len++;
        g_items[id].k = (int16_t)k;
        g_items[id].ri = (int16_t)ri;
        g_items[id].dot = (int16_t)dot;
        g_items[id].org = (int16_t)org;
        g_items[id].bp_head = -1;
        g_items[id].bp_tail = -1;
        set_slot(k, ri, dot, org, id);

        if (dot < g_rlen[ri]) {
            int wait_sym = g_rhs[ri][dot];
            if ((g_nonterm_mask >> wait_sym) & 1ULL) {
                if (add_wait(k, wait_sym, id) < 0) return -1;
            }
        }
        if (push_agenda) {
            if (*agenda_len >= g_pos_agenda_cap) {
                int ncap = g_pos_agenda_cap * 2;
                int32_t *na = (int32_t *)realloc(g_pos_agenda, (size_t)ncap * sizeof(int32_t));
                if (!na) return -1;
                g_pos_agenda = na;
                g_pos_agenda_cap = ncap;
            }
            g_pos_agenda[(*agenda_len)++] = id;
        }
    }
    if (has_bp) {
        if (add_bp(id, bp_m, bp_sym, bp_stem_idx) < 0) return -1;
    }
    return id;
}

static PyObject *py_init_grammar(PyObject *self, PyObject *args) {
    (void)self;
    int num_syms, elems_sym, args_sym;
    unsigned long long nonterm_mask, nullable_mask;
    PyObject *rules_obj, *req_obj;

    if (!PyArg_ParseTuple(args, "iKKOOii",
                          &num_syms, &nonterm_mask, &nullable_mask,
                          &rules_obj, &req_obj, &elems_sym, &args_sym)) {
        return NULL;
    }
    if (num_syms <= 0 || num_syms > MAX_SYMS) {
        PyErr_SetString(PyExc_ValueError, "num_syms out of range");
        return NULL;
    }
    Py_ssize_t nr = PySequence_Size(rules_obj);
    if (nr <= 0 || nr > MAX_RULES || PySequence_Size(req_obj) != nr) {
        PyErr_SetString(PyExc_ValueError, "rules size invalid");
        return NULL;
    }

    memset(g_by_lhs_cnt, 0, sizeof(g_by_lhs_cnt));
    g_num_syms = num_syms;
    g_num_rules = (int)nr;
    g_nonterm_mask = (uint64_t)nonterm_mask;
    g_nullable_mask = (uint64_t)nullable_mask;
    g_elems_sym = elems_sym;
    g_args_sym = args_sym;

    for (int ri = 0; ri < g_num_rules; ri++) {
        PyObject *item = PySequence_GetItem(rules_obj, ri);
        if (!item) return NULL;
        PyObject *lhs_o = PySequence_GetItem(item, 0);
        PyObject *rhs_o = PySequence_GetItem(item, 1);
        Py_DECREF(item);
        if (!lhs_o || !rhs_o) {
            Py_XDECREF(lhs_o);
            Py_XDECREF(rhs_o);
            return NULL;
        }
        int lhs = (int)PyLong_AsLong(lhs_o);
        Py_DECREF(lhs_o);
        Py_ssize_t rlen = PySequence_Size(rhs_o);
        if (lhs < 0 || lhs >= num_syms || rlen < 0 || rlen > MAX_RHS) {
            Py_DECREF(rhs_o);
            PyErr_SetString(PyExc_ValueError, "rule lhs/rhs out of range");
            return NULL;
        }
        g_lhs[ri] = lhs;
        g_rlen[ri] = (int)rlen;
        for (int j = 0; j < (int)rlen; j++) {
            PyObject *s_o = PySequence_GetItem(rhs_o, j);
            g_rhs[ri][j] = (int)PyLong_AsLong(s_o);
            Py_DECREF(s_o);
        }
        Py_DECREF(rhs_o);

        PyObject *rq_o = PySequence_GetItem(req_obj, ri);
        g_req[ri] = (uint64_t)PyLong_AsUnsignedLongLong(rq_o);
        Py_DECREF(rq_o);

        g_by_lhs[lhs][g_by_lhs_cnt[lhs]++] = ri;
    }

    if (ensure_buffers() < 0) {
        PyErr_NoMemory();
        return NULL;
    }
    g_ready = 1;
    Py_RETURN_NONE;
}

typedef struct {
    int sym;
    int i;
    int j;
} SymKey;

static inline size_t sym_map_idx(int sym, int i, int j) {
    return ((size_t)sym * (MAX_LEN + 1) + (size_t)i) * (MAX_LEN + 1) + (size_t)j;
}

static PyObject *py_parse_dag(PyObject *self, PyObject *args) {
    (void)self;
    PyObject *lat_obj;
    int start_sym;
    if (!g_ready) {
        PyErr_SetString(PyExc_RuntimeError, "grammar not initialized");
        return NULL;
    }
    if (!PyArg_ParseTuple(args, "Oi", &lat_obj, &start_sym)) {
        return NULL;
    }
    Py_ssize_t n_ss = PySequence_Size(lat_obj);
    if (n_ss < 0 || n_ss > MAX_LEN - 1) {
        PyErr_SetString(PyExc_ValueError, "lattice length out of range");
        return NULL;
    }
    int n = (int)n_ss;
    if (start_sym < 0 || start_sym >= g_num_syms) {
        PyErr_SetString(PyExc_ValueError, "start_sym out of range");
        return NULL;
    }

    int lat_cnt[MAX_LEN];
    int lat_tag[MAX_LEN][MAX_TOK_AT];
    PyObject *lat_stem[MAX_LEN][MAX_TOK_AT];
    uint64_t pos_term_mask[MAX_LEN + 1];
    uint64_t suffix_mask[MAX_LEN + 1];

    for (int k = 0; k < n; k++) {
        PyObject *cell = PySequence_Fast(PyList_Check(lat_obj) ? PyList_GET_ITEM(lat_obj, k) : PyTuple_GET_ITEM(lat_obj, k), "cell");
        if (!cell) return NULL;
        Py_ssize_t m = PySequence_Fast_GET_SIZE(cell);
        if (m > MAX_TOK_AT) m = MAX_TOK_AT;
        lat_cnt[k] = (int)m;
        uint64_t mask = 0;
        PyObject **elts = PySequence_Fast_ITEMS(cell);
        for (int j = 0; j < (int)m; j++) {
            PyObject *pair = elts[j];
            int tid = (int)PyLong_AsLong(PyTuple_GET_ITEM(pair, 0));
            PyObject *stem = PyTuple_GET_ITEM(pair, 1);
            lat_tag[k][j] = tid;
            lat_stem[k][j] = stem; /* borrowed ref kept alive by lat_obj during call */
            mask |= (1ULL << tid);
        }
        pos_term_mask[k] = mask;
        Py_DECREF(cell);
    }
    pos_term_mask[n] = 0;
    suffix_mask[n] = 0;
    for (int k = n - 1; k >= 0; k--) {
        suffix_mask[k] = suffix_mask[k + 1] | pos_term_mask[k];
    }

    g_items_len = 0;
    g_bps_len = 0;
    g_waits_len = 0;
    for (int k = 0; k <= n; k++) {
        for (int s = 0; s < g_num_syms; s++) {
            g_wait_head[k][s] = -1;
            g_wait_tail[k][s] = -1;
        }
    }

    int32_t next_pos_start = 0;
    int oom = 0;

    for (int k = 0; k <= n; k++) {
        int agenda_len = 0;
        if (k == 0) {
            int cnt = g_by_lhs_cnt[start_sym];
            for (int idx = 0; idx < cnt; idx++) {
                int ri = g_by_lhs[start_sym][idx];
                if ((g_req[ri] & ~suffix_mask[0]) != 0ULL) continue;
                if (add_item(0, ri, 0, 0, 0, 0, 0, -1, 1, &agenda_len) < 0) { oom = 1; break; }
            }
        } else {
            /* Items scanned from k-1 into chart[k] are g_items[next_pos_start .. g_items_len-1] */
            for (int32_t id = next_pos_start; id < g_items_len; id++) {
                if (g_items[id].k == k) {
                    if (agenda_len >= g_pos_agenda_cap) {
                        int ncap = g_pos_agenda_cap * 2;
                        int32_t *na = (int32_t *)realloc(g_pos_agenda, (size_t)ncap * sizeof(int32_t));
                        if (!na) { oom = 1; break; }
                        g_pos_agenda = na;
                        g_pos_agenda_cap = ncap;
                    }
                    g_pos_agenda[agenda_len++] = id;
                }
            }
        }
        if (oom) break;

        uint64_t predicted_mask = 0ULL;
        uint64_t completed_at_k[MAX_LEN + 1];
        memset(completed_at_k, 0, (size_t)(k + 1) * sizeof(uint64_t));

        int cur_items_end_before_scan = g_items_len;
        int ai = 0;
        while (ai < agenda_len) {
            int32_t id = g_pos_agenda[ai++];
            int ri = g_items[id].ri;
            int dot = g_items[id].dot;
            int org = g_items[id].org;
            int rlen = g_rlen[ri];

            if (dot < rlen) {
                int sym = g_rhs[ri][dot];
                if ((g_nonterm_mask >> sym) & 1ULL) {
                    if (!((predicted_mask >> sym) & 1ULL)) {
                        predicted_mask |= (1ULL << sym);
                        int cnt = g_by_lhs_cnt[sym];
                        uint64_t avail = suffix_mask[k];
                        for (int idx = 0; idx < cnt; idx++) {
                            int rj = g_by_lhs[sym][idx];
                            if ((g_req[rj] & ~avail) != 0ULL) continue;
                            if (add_item(k, rj, 0, k, 0, 0, 0, -1, 1, &agenda_len) < 0) { oom = 1; break; }
                        }
                        if (oom) break;
                    }
                    if (((g_nullable_mask >> sym) & 1ULL) || ((completed_at_k[k] >> sym) & 1ULL)) {
                        if (add_item(k, ri, dot + 1, org, 1, (int16_t)k, (int16_t)sym, -1, 1, &agenda_len) < 0) {
                            oom = 1; break;
                        }
                    }
                } else if (k < n && ((pos_term_mask[k] >> sym) & 1ULL)) {
                    int m = lat_cnt[k];
                    for (int j = 0; j < m; j++) {
                        if (lat_tag[k][j] == sym) {
                            int dummy = 0;
                            if (add_item(k + 1, ri, dot + 1, org, 1, (int16_t)k, (int16_t)sym, (int16_t)j, 0, &dummy) < 0) {
                                oom = 1; break;
                            }
                        }
                    }
                    if (oom) break;
                }
            } else {
                int lhs = g_lhs[ri];
                if (!((completed_at_k[org] >> lhs) & 1ULL)) {
                    completed_at_k[org] |= (1ULL << lhs);
                    int32_t wcur = g_wait_head[org][lhs];
                    int32_t wstop = g_wait_tail[org][lhs];
                    if (wcur != -1) {
                        while (1) {
                            int32_t wid = g_waits[wcur].item_id;
                            int wnext = g_waits[wcur].next;
                            int wri = g_items[wid].ri;
                            int wdot = g_items[wid].dot;
                            int worg = g_items[wid].org;
                            if (add_item(k, wri, wdot + 1, worg, 1, (int16_t)org, (int16_t)lhs, -1, 1, &agenda_len) < 0) {
                                oom = 1; break;
                            }
                            if (wcur == wstop || wnext == -1) break;
                            wcur = wnext;
                        }
                        if (oom) break;
                    }
                }
            }
        }
        if (oom) break;
        /* Scanned items for k+1 may have been interleaved with k's agenda items in g_items;
           start search from cur_items_end_before_scan (safe lower bound: 0..g_items_len filtered by .k == k+1) */
        next_pos_start = cur_items_end_before_scan;
    }

    if (oom) {
        for (int32_t i = 0; i < g_items_len; i++) {
            set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
        }
        PyErr_NoMemory();
        return NULL;
    }

    /* Check if parsed */
    int is_parsed = 0;
    for (int idx = 0; idx < g_by_lhs_cnt[start_sym]; idx++) {
        int ri = g_by_lhs[start_sym][idx];
        if (get_slot(n, ri, g_rlen[ri], 0) != -1) {
            is_parsed = 1;
            break;
        }
    }

    if (!is_parsed) {
        int best_k = 0;
        for (int k = n; k >= 0; k--) {
            int hit = 0;
            if (g_elems_sym >= 0) {
                for (int idx = 0; idx < g_by_lhs_cnt[g_elems_sym]; idx++) {
                    int ri = g_by_lhs[g_elems_sym][idx];
                    if (get_slot(k, ri, g_rlen[ri], 0) != -1) { hit = 1; break; }
                }
            }
            if (!hit && g_args_sym >= 0) {
                for (int idx = 0; idx < g_by_lhs_cnt[g_args_sym]; idx++) {
                    int ri = g_by_lhs[g_args_sym][idx];
                    if (get_slot(k, ri, g_rlen[ri], 0) != -1) { hit = 1; break; }
                }
            }
            if (hit) { best_k = k; break; }
        }
        for (int32_t i = 0; i < g_items_len; i++) {
            set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
        }
        return Py_BuildValue("(OiOO)", Py_False, best_k, Py_None, Py_None);
    }

    /* Reachable top-down DAG extraction from (start_sym, 0, n) */
    int sym_cap = 256, sym_len = 0;
    SymKey *sym_q = (SymKey *)malloc((size_t)sym_cap * sizeof(SymKey));
    int item_cap = 512, item_len = 0;
    int32_t *item_q = (int32_t *)malloc((size_t)item_cap * sizeof(int32_t));
    int32_t *item_map = (int32_t *)malloc((size_t)(g_items_len + 1) * sizeof(int32_t));
    if (!sym_q || !item_q || !item_map) {
        free(sym_q); free(item_q); free(item_map);
        for (int32_t i = 0; i < g_items_len; i++) {
            set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
        }
        PyErr_NoMemory();
        return NULL;
    }
    memset(item_map, -1, (size_t)(g_items_len + 1) * sizeof(int32_t));

    /* Enqueue root (start_sym, 0, n) -> sid 0 */
    g_sym_map[sym_map_idx(start_sym, 0, n)] = 0;
    sym_q[sym_len++] = (SymKey){start_sym, 0, n};

    PyObject *py_sym_nodes = PyList_New(0);
    PyObject *py_item_nodes = PyList_New(0);
    if (!py_sym_nodes || !py_item_nodes) goto fail_dag;

    int si = 0, ii = 0;
    while (si < sym_len || ii < item_len) {
        while (si < sym_len) {
            SymKey sk = sym_q[si++];
            int cnt = g_by_lhs_cnt[sk.sym];
            PyObject *rule_list = PyList_New(0);
            if (!rule_list) goto fail_dag;
            for (int idx = 0; idx < cnt; idx++) {
                int ri = g_by_lhs[sk.sym][idx];
                int rlen = g_rlen[ri];
                int32_t slot = get_slot(sk.j, ri, rlen, sk.i);
                if (slot == -1) continue;
                int32_t iid = -1;
                if (rlen > 0) {
                    iid = item_map[slot];
                    if (iid == -1) {
                        iid = item_len;
                        item_map[slot] = iid;
                        if (item_len >= item_cap) {
                            item_cap *= 2;
                            int32_t *nq = (int32_t *)realloc(item_q, (size_t)item_cap * sizeof(int32_t));
                            if (!nq) { Py_DECREF(rule_list); goto fail_dag; }
                            item_q = nq;
                        }
                        item_q[item_len++] = slot;
                    }
                }
                PyObject *tup = Py_BuildValue("(ii)", ri, (int)iid);
                if (!tup || PyList_Append(rule_list, tup) < 0) {
                    Py_XDECREF(tup);
                    Py_DECREF(rule_list);
                    goto fail_dag;
                }
                Py_DECREF(tup);
            }
            if (PyList_Append(py_sym_nodes, rule_list) < 0) {
                Py_DECREF(rule_list);
                goto fail_dag;
            }
            Py_DECREF(rule_list);
        }

        while (ii < item_len) {
            int32_t slot = item_q[ii++];
            int ri = g_items[slot].ri;
            int dot = g_items[slot].dot;
            int org = g_items[slot].org;
            int k = g_items[slot].k;
            PyObject *bp_list = PyList_New(0);
            if (!bp_list) goto fail_dag;

            int32_t bcur = g_items[slot].bp_head;
            while (bcur != -1) {
                BPEdge *e = &g_bps[bcur];
                int32_t prev_iid = -1;
                if (dot >= 2) {
                    int32_t pslot = get_slot(e->m, ri, dot - 1, org);
                    if (pslot == -1) { bcur = e->next; continue; }
                    prev_iid = item_map[pslot];
                    if (prev_iid == -1) {
                        prev_iid = item_len;
                        item_map[pslot] = prev_iid;
                        if (item_len >= item_cap) {
                            item_cap *= 2;
                            int32_t *nq = (int32_t *)realloc(item_q, (size_t)item_cap * sizeof(int32_t));
                            if (!nq) { Py_DECREF(bp_list); goto fail_dag; }
                            item_q = nq;
                        }
                        item_q[item_len++] = pslot;
                    }
                }
                PyObject *tup = NULL;
                if (e->stem_idx >= 0) {
                    PyObject *stem = lat_stem[e->m][e->stem_idx];
                    tup = Py_BuildValue("(iOO)", (int)prev_iid, Py_True, stem);
                } else {
                    size_t smi = sym_map_idx(e->sym, e->m, k);
                    int32_t csid = g_sym_map[smi];
                    if (csid == -1) {
                        csid = sym_len;
                        g_sym_map[smi] = csid;
                        if (sym_len >= sym_cap) {
                            sym_cap *= 2;
                            SymKey *nq = (SymKey *)realloc(sym_q, (size_t)sym_cap * sizeof(SymKey));
                            if (!nq) { Py_DECREF(bp_list); goto fail_dag; }
                            sym_q = nq;
                        }
                        sym_q[sym_len++] = (SymKey){e->sym, e->m, k};
                    }
                    tup = Py_BuildValue("(iOi)", (int)prev_iid, Py_False, (int)csid);
                }
                if (!tup || PyList_Append(bp_list, tup) < 0) {
                    Py_XDECREF(tup);
                    Py_DECREF(bp_list);
                    goto fail_dag;
                }
                Py_DECREF(tup);
                bcur = e->next;
            }
            if (PyList_Append(py_item_nodes, bp_list) < 0) {
                Py_DECREF(bp_list);
                goto fail_dag;
            }
            Py_DECREF(bp_list);
        }
    }

    for (int s = 0; s < sym_len; s++) {
        g_sym_map[sym_map_idx(sym_q[s].sym, sym_q[s].i, sym_q[s].j)] = -1;
    }
    for (int32_t i = 0; i < g_items_len; i++) {
        set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
    }
    free(sym_q);
    free(item_q);
    free(item_map);

    PyObject *ret = Py_BuildValue("(OiNN)", Py_True, n, py_sym_nodes, py_item_nodes);
    return ret;

fail_dag:
    for (int s = 0; s < sym_len; s++) {
        g_sym_map[sym_map_idx(sym_q[s].sym, sym_q[s].i, sym_q[s].j)] = -1;
    }
    for (int32_t i = 0; i < g_items_len; i++) {
        set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
    }
    free(sym_q);
    free(item_q);
    free(item_map);
    Py_XDECREF(py_sym_nodes);
    Py_XDECREF(py_item_nodes);
    if (!PyErr_Occurred()) PyErr_NoMemory();
    return NULL;
}

static PyMethodDef KsemFastMethods[] = {
    {"init_grammar", py_init_grammar, METH_VARARGS, "Initialize Earley grammar tables."},
    {"parse_dag", py_parse_dag, METH_VARARGS, "Run Earley recognition and return reachable SPPF DAG."},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef ksemfastmodule = {
    PyModuleDef_HEAD_INIT,
    "_ksem_fast",
    "C-accelerated Earley parser and SPPF DAG extractor for ksem.",
    -1,
    KsemFastMethods,
    NULL,
    NULL,
    NULL,
    NULL
};

PyMODINIT_FUNC PyInit__ksem_fast(void) {
    return PyModule_Create(&ksemfastmodule);
}
