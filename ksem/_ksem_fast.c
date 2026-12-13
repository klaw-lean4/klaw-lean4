#define PY_SSIZE_T_CLEAN
#include <Python.h>
#include <limits.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

/*
 * _ksem_fast.c — Deterministic Earley recognizer + reachable SPPF DAG extractor
 * and hash-consed lazy K-best attribute-grammar evaluator for ksem/ksem.py.
 * Grammar and semantic rule tables are passed from Python at module import time,
 * so ksem.py remains the single source of truth for all rules and costs.
 */

#define MAX_SYMS   64
#define MAX_RULES  256
#define MAX_RHS    5
#define MAX_LEN    64
#define MAX_K      16

enum SemOp {
    OP_EMPTY    = 0,
    OP_ID1      = 1,
    OP_TAG1     = 2,
    OP_TAG2     = 3,
    OP_CONS     = 4,
    OP_PRE_TAG  = 5,
    OP_NP_HEAD  = 6,
    OP_NP_CONJ  = 7,
    OP_RELCL    = 8,
    OP_ADV      = 9,
    OP_CONDV    = 10,
    OP_EXC      = 11,
    OP_PY_CALL  = 12
};

static int g_ready = 0;
static int g_sem_ready = 0;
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

/* Semantic evaluation tables */
static int g_top_k = 12;
static int g_rule_cost[MAX_RULES];
static int g_rule_op[MAX_RULES];
static PyObject *g_rule_tag[MAX_RULES];
static PyObject *g_rule_fn[MAX_RULES];

static PyObject *g_empty_tuple = NULL;
static PyObject *g_s_leaf = NULL;
static PyObject *g_s_of = NULL;
static PyObject *g_s_mod = NULL;
static PyObject *g_s_gen = NULL;
static PyObject *g_s_and = NULL;
static PyObject *g_s_or = NULL;
static PyObject *g_s_ADV = NULL;
static PyObject *g_s_COND = NULL;
static PyObject *g_s_EXC = NULL;
static PyObject *g_s_OBJ = NULL;
static PyObject *g_s_DAT = NULL;
static PyObject *g_s_INS = NULL;
static PyObject *g_s_NOM = NULL;
static PyObject *g_s_TOP = NULL;
static PyObject *g_s_COM = NULL;
static PyObject *g_or_words[5] = {NULL, NULL, NULL, NULL, NULL};

typedef struct {
    int32_t next;
    int16_t m;
    int16_t sym;
    int32_t stem_idx; /* -1 for nonterminal (sym, m, k); >=0 for terminal stem at lat[m][stem_idx] */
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

/* Reusable per-thread Earley buffers (thread-safe across concurrent Python threads) */
static _Thread_local int32_t *g_slot_table = NULL;
static _Thread_local int g_slot_stride = 0;

static _Thread_local ItemNode *g_items = NULL;
static _Thread_local int g_items_cap = 0;
static _Thread_local int g_items_len = 0;

static _Thread_local BPEdge *g_bps = NULL;
static _Thread_local int g_bps_cap = 0;
static _Thread_local int g_bps_len = 0;

static _Thread_local WaitNode *g_waits = NULL;
static _Thread_local int g_waits_cap = 0;
static _Thread_local int g_waits_len = 0;

static _Thread_local int32_t g_wait_head[MAX_LEN + 1][MAX_SYMS];
static _Thread_local int32_t g_wait_tail[MAX_LEN + 1][MAX_SYMS];

static _Thread_local int32_t *g_pos_agenda = NULL;
static _Thread_local int g_pos_agenda_cap = 0;

static _Thread_local int32_t *g_sym_map = NULL;

static int ensure_buffers(void) {
    int stride = g_num_rules * (MAX_RHS + 1) * (MAX_LEN + 1);
    if (stride <= 0) return -1;
    size_t total = (size_t)(MAX_LEN + 1) * (size_t)stride;
    if (!g_slot_table || g_slot_stride != stride) {
        free(g_slot_table);
        g_slot_table = (int32_t *)malloc(total * sizeof(int32_t));
        if (!g_slot_table) { g_slot_stride = 0; return -1; }
        g_slot_stride = stride;
    }
    memset(g_slot_table, -1, total * sizeof(int32_t));
    size_t sm_total = (size_t)MAX_SYMS * (MAX_LEN + 1) * (MAX_LEN + 1);
    if (!g_sym_map) {
        g_sym_map = (int32_t *)malloc(sm_total * sizeof(int32_t));
        if (!g_sym_map) return -1;
    }
    memset(g_sym_map, -1, sm_total * sizeof(int32_t));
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

static inline void clear_active_slots(void) {
    for (int32_t i = 0; i < g_items_len; i++) {
        set_slot(g_items[i].k, g_items[i].ri, g_items[i].dot, g_items[i].org, -1);
    }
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

static int add_bp(int32_t item_id, int16_t m, int16_t sym, int32_t stem_idx) {
    int32_t cur = g_items[item_id].bp_head;
    while (cur != -1) {
        BPEdge *e = &g_bps[cur];
        if (e->m == m && e->sym == sym && e->stem_idx == stem_idx) {
            return 0;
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
    int has_bp, int16_t bp_m, int16_t bp_sym, int32_t bp_stem_idx,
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

static void clear_sem_tables(void) {
    g_sem_ready = 0;
    for (int i = 0; i < MAX_RULES; i++) {
        Py_CLEAR(g_rule_tag[i]);
        Py_CLEAR(g_rule_fn[i]);
    }
}

static void clear_interned_consts(void) {
    Py_CLEAR(g_empty_tuple);
    Py_CLEAR(g_s_leaf);
    Py_CLEAR(g_s_of);
    Py_CLEAR(g_s_mod);
    Py_CLEAR(g_s_gen);
    Py_CLEAR(g_s_and);
    Py_CLEAR(g_s_or);
    Py_CLEAR(g_s_ADV);
    Py_CLEAR(g_s_COND);
    Py_CLEAR(g_s_EXC);
    Py_CLEAR(g_s_OBJ);
    Py_CLEAR(g_s_DAT);
    Py_CLEAR(g_s_INS);
    Py_CLEAR(g_s_NOM);
    Py_CLEAR(g_s_TOP);
    Py_CLEAR(g_s_COM);
    for (int i = 0; i < 5; i++) {
        Py_CLEAR(g_or_words[i]);
    }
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
    if (elems_sym < -1 || elems_sym >= num_syms || args_sym < -1 || args_sym >= num_syms) {
        PyErr_SetString(PyExc_ValueError, "elems_sym/args_sym out of range");
        return NULL;
    }
    Py_ssize_t nr = PySequence_Size(rules_obj);
    if (nr <= 0 || nr > MAX_RULES || PySequence_Size(req_obj) != nr) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "rules size invalid");
        return NULL;
    }

    g_ready = 0;
    clear_sem_tables();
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
        long lhs_l = PyLong_AsLong(lhs_o);
        Py_DECREF(lhs_o);
        if (PyErr_Occurred()) { Py_DECREF(rhs_o); return NULL; }
        Py_ssize_t rlen = PySequence_Size(rhs_o);
        if (lhs_l < 0 || lhs_l >= num_syms || rlen < 0 || rlen > MAX_RHS) {
            Py_DECREF(rhs_o);
            if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "rule lhs/rhs out of range");
            return NULL;
        }
        int lhs = (int)lhs_l;
        g_lhs[ri] = lhs;
        g_rlen[ri] = (int)rlen;
        for (int j = 0; j < (int)rlen; j++) {
            PyObject *s_o = PySequence_GetItem(rhs_o, j);
            if (!s_o) { Py_DECREF(rhs_o); return NULL; }
            long sym_l = PyLong_AsLong(s_o);
            Py_DECREF(s_o);
            if (PyErr_Occurred() || sym_l < 0 || sym_l >= num_syms) {
                Py_DECREF(rhs_o);
                if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "rhs symbol out of range");
                return NULL;
            }
            g_rhs[ri][j] = (int)sym_l;
        }
        Py_DECREF(rhs_o);

        PyObject *rq_o = PySequence_GetItem(req_obj, ri);
        if (!rq_o) return NULL;
        unsigned long long rq_v = PyLong_AsUnsignedLongLong(rq_o);
        Py_DECREF(rq_o);
        if (PyErr_Occurred()) return NULL;
        g_req[ri] = (uint64_t)rq_v;

        g_by_lhs[lhs][g_by_lhs_cnt[lhs]++] = ri;
    }

    if (ensure_buffers() < 0) {
        PyErr_NoMemory();
        return NULL;
    }
    g_ready = 1;
    Py_RETURN_NONE;
}

static PyObject *py_init_sem(PyObject *self, PyObject *args) {
    (void)self;
    int top_k;
    PyObject *costs_obj, *ops_obj, *tags_obj, *fns_obj;
    if (!g_ready) {
        PyErr_SetString(PyExc_RuntimeError, "init_grammar must be called first");
        return NULL;
    }
    if (!PyArg_ParseTuple(args, "iOOOO", &top_k, &costs_obj, &ops_obj, &tags_obj, &fns_obj)) {
        return NULL;
    }
    if (top_k <= 0 || top_k > MAX_K) {
        PyErr_SetString(PyExc_ValueError, "top_k out of range");
        return NULL;
    }
    if (PySequence_Size(costs_obj) != g_num_rules ||
        PySequence_Size(ops_obj) != g_num_rules ||
        PySequence_Size(tags_obj) != g_num_rules ||
        PySequence_Size(fns_obj) != g_num_rules) {
        if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "sem table length mismatch");
        return NULL;
    }

    clear_sem_tables();
    g_top_k = top_k;
    for (int ri = 0; ri < g_num_rules; ri++) {
        PyObject *co = PySequence_GetItem(costs_obj, ri);
        PyObject *oo = PySequence_GetItem(ops_obj, ri);
        PyObject *to = PySequence_GetItem(tags_obj, ri);
        PyObject *fo = PySequence_GetItem(fns_obj, ri);
        if (!co || !oo || !to || !fo) {
            Py_XDECREF(co); Py_XDECREF(oo); Py_XDECREF(to); Py_XDECREF(fo);
            clear_sem_tables();
            return NULL;
        }
        long cl = PyLong_AsLong(co);
        Py_DECREF(co);
        if (PyErr_Occurred()) {
            Py_DECREF(oo); Py_DECREF(to); Py_DECREF(fo);
            clear_sem_tables();
            return NULL;
        }
        long ol = PyLong_AsLong(oo);
        Py_DECREF(oo);
        if (PyErr_Occurred() || ol < 0 || ol > OP_PY_CALL) {
            Py_DECREF(to); Py_DECREF(fo);
            clear_sem_tables();
            if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "sem op out of range");
            return NULL;
        }
        g_rule_cost[ri] = (int)cl;
        g_rule_op[ri] = (int)ol;
        g_rule_tag[ri] = to;
        g_rule_fn[ri] = fo;
    }

    if (!g_empty_tuple) {
        g_empty_tuple = PyTuple_New(0);
        g_s_leaf = PyUnicode_InternFromString("leaf");
        g_s_of   = PyUnicode_InternFromString("of");
        g_s_mod  = PyUnicode_InternFromString("mod");
        g_s_gen  = PyUnicode_InternFromString("gen");
        g_s_and  = PyUnicode_InternFromString("and");
        g_s_or   = PyUnicode_InternFromString("or");
        g_s_ADV  = PyUnicode_InternFromString("ADV");
        g_s_COND = PyUnicode_InternFromString("COND");
        g_s_EXC  = PyUnicode_InternFromString("EXC");
        g_s_OBJ  = PyUnicode_InternFromString("OBJ");
        g_s_DAT  = PyUnicode_InternFromString("DAT");
        g_s_INS  = PyUnicode_InternFromString("INS");
        g_s_NOM  = PyUnicode_InternFromString("NOM");
        g_s_TOP  = PyUnicode_InternFromString("TOP");
        g_s_COM  = PyUnicode_InternFromString("COM");
        g_or_words[0] = PyUnicode_FromString("또는");
        g_or_words[1] = PyUnicode_FromString("혹은");
        g_or_words[2] = PyUnicode_FromString("이나");
        g_or_words[3] = PyUnicode_FromString("나");
        g_or_words[4] = PyUnicode_FromString("이든");
        if (!g_empty_tuple || !g_s_leaf || !g_s_of || !g_s_mod || !g_s_gen ||
            !g_s_and || !g_s_or || !g_s_ADV || !g_s_COND || !g_s_EXC ||
            !g_s_OBJ || !g_s_DAT || !g_s_INS || !g_s_NOM || !g_s_TOP || !g_s_COM ||
            !g_or_words[0] || !g_or_words[1] || !g_or_words[2] || !g_or_words[3] || !g_or_words[4]) {
            clear_interned_consts();
            clear_sem_tables();
            return NULL;
        }
    }
    g_sem_ready = 1;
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

static inline PyObject *get_lattice_stem(PyObject **lat_cells, int m, int32_t stem_idx) {
    PyObject *pair = PySequence_Fast_ITEMS(lat_cells[m])[stem_idx];
    return PyTuple_GET_ITEM(pair, 1);
}

/*
 * Shared Earley recognition loop (supports arbitrary number of tags per lattice cell).
 * Returns:
 *   1 if parsed at (start_sym, 0, n) (caller must clear_active_slots after DAG extraction)
 *   0 if not parsed (*out_best_k is set and active slots are ALREADY cleared)
 *  -1 on Python/OOM exception (active slots ALREADY cleared)
 */
static int run_earley_core(
    PyObject *lat_obj,
    int start_sym,
    int *out_n,
    int *out_best_k
) {
    if (!PyList_Check(lat_obj) && !PyTuple_Check(lat_obj)) {
        PyErr_SetString(PyExc_TypeError, "lattice must be a list or tuple");
        return -1;
    }
    Py_ssize_t n_ss = PySequence_Fast_GET_SIZE(lat_obj);
    if (n_ss < 0 || n_ss > MAX_LEN - 1) {
        PyErr_SetString(PyExc_ValueError, "lattice length out of range");
        return -1;
    }
    int n = (int)n_ss;
    if (start_sym < 0 || start_sym >= g_num_syms) {
        PyErr_SetString(PyExc_ValueError, "start_sym out of range");
        return -1;
    }
    *out_n = n;
    int expected_stride = g_num_rules * (MAX_RHS + 1) * (MAX_LEN + 1);
    if ((!g_slot_table || g_slot_stride != expected_stride || !g_sym_map) && ensure_buffers() < 0) {
        PyErr_NoMemory();
        return -1;
    }

    int lat_cnt[MAX_LEN];
    int lat_off[MAX_LEN];
    int stack_tags[MAX_LEN * 8];
    int *lat_tags = stack_tags;
    int tags_cap = MAX_LEN * 8;
    int tags_len = 0;

    uint64_t pos_term_mask[MAX_LEN + 1];
    uint64_t suffix_mask[MAX_LEN + 1];
    PyObject **lat_cells = PySequence_Fast_ITEMS(lat_obj);

    for (int k = 0; k < n; k++) {
        PyObject *raw_cell = lat_cells[k];
        if (!PyList_Check(raw_cell) && !PyTuple_Check(raw_cell)) {
            if (lat_tags != stack_tags) free(lat_tags);
            PyErr_SetString(PyExc_TypeError, "lattice cell must be a list or tuple");
            return -1;
        }
        Py_ssize_t m_ss = PySequence_Fast_GET_SIZE(raw_cell);
        if (m_ss < 0 || m_ss > INT32_MAX - tags_len) {
            if (lat_tags != stack_tags) free(lat_tags);
            PyErr_NoMemory();
            return -1;
        }
        int m = (int)m_ss;
        if (tags_len + m > tags_cap) {
            int ncap = tags_cap * 2;
            while (ncap < tags_len + m) ncap *= 2;
            int *nt = (lat_tags == stack_tags)
                ? (int *)malloc((size_t)ncap * sizeof(int))
                : (int *)realloc(lat_tags, (size_t)ncap * sizeof(int));
            if (!nt) {
                if (lat_tags != stack_tags) free(lat_tags);
                PyErr_NoMemory();
                return -1;
            }
            if (lat_tags == stack_tags && tags_len > 0) {
                memcpy(nt, stack_tags, (size_t)tags_len * sizeof(int));
            }
            lat_tags = nt;
            tags_cap = ncap;
        }
        lat_off[k] = tags_len;
        lat_cnt[k] = m;
        uint64_t mask = 0;
        PyObject **elts = PySequence_Fast_ITEMS(raw_cell);
        for (int j = 0; j < m; j++) {
            PyObject *pair = elts[j];
            if (!PyTuple_Check(pair) || PyTuple_GET_SIZE(pair) < 2) {
                if (lat_tags != stack_tags) free(lat_tags);
                PyErr_SetString(PyExc_TypeError, "lattice token must be a (tag_id, stem) tuple");
                return -1;
            }
            long tid_l = PyLong_AsLong(PyTuple_GET_ITEM(pair, 0));
            if (PyErr_Occurred() || tid_l < 0 || tid_l >= g_num_syms) {
                if (lat_tags != stack_tags) free(lat_tags);
                if (!PyErr_Occurred()) PyErr_SetString(PyExc_ValueError, "tag_id out of range");
                return -1;
            }
            int tid = (int)tid_l;
            lat_tags[tags_len + j] = tid;
            mask |= (1ULL << tid);
        }
        tags_len += m;
        pos_term_mask[k] = mask;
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
                    int base_off = lat_off[k];
                    for (int j = 0; j < m; j++) {
                        if (lat_tags[base_off + j] == sym) {
                            int dummy = 0;
                            if (add_item(k + 1, ri, dot + 1, org, 1, (int16_t)k, (int16_t)sym, (int32_t)j, 0, &dummy) < 0) {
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
        next_pos_start = cur_items_end_before_scan;
    }

    if (lat_tags != stack_tags) free(lat_tags);

    if (oom) {
        clear_active_slots();
        PyErr_NoMemory();
        return -1;
    }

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
            if (g_elems_sym >= 0 && g_elems_sym < g_num_syms) {
                for (int idx = 0; idx < g_by_lhs_cnt[g_elems_sym]; idx++) {
                    int ri = g_by_lhs[g_elems_sym][idx];
                    if (get_slot(k, ri, g_rlen[ri], 0) != -1) { hit = 1; break; }
                }
            }
            if (!hit && g_args_sym >= 0 && g_args_sym < g_num_syms) {
                for (int idx = 0; idx < g_by_lhs_cnt[g_args_sym]; idx++) {
                    int ri = g_by_lhs[g_args_sym][idx];
                    if (get_slot(k, ri, g_rlen[ri], 0) != -1) { hit = 1; break; }
                }
            }
            if (hit) { best_k = k; break; }
        }
        clear_active_slots();
        *out_best_k = best_k;
        return 0;
    }
    return 1;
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

    int n = 0, best_k = 0;
    int rc = run_earley_core(lat_obj, start_sym, &n, &best_k);
    if (rc < 0) return NULL;
    if (rc == 0) {
        return Py_BuildValue("(OiOO)", Py_False, best_k, Py_None, Py_None);
    }

    PyObject **lat_cells = PySequence_Fast_ITEMS(lat_obj);
    int sym_cap = 256, sym_len = 0;
    SymKey *sym_q = (SymKey *)malloc((size_t)sym_cap * sizeof(SymKey));
    int item_cap = 512, item_len = 0;
    int32_t *item_q = (int32_t *)malloc((size_t)item_cap * sizeof(int32_t));
    int32_t *item_map = (int32_t *)malloc((size_t)(g_items_len + 1) * sizeof(int32_t));
    PyObject *py_sym_nodes = NULL;
    PyObject *py_item_nodes = NULL;
    if (!sym_q || !item_q || !item_map) {
        free(sym_q); free(item_q); free(item_map);
        clear_active_slots();
        PyErr_NoMemory();
        return NULL;
    }
    memset(item_map, -1, (size_t)(g_items_len + 1) * sizeof(int32_t));

    g_sym_map[sym_map_idx(start_sym, 0, n)] = 0;
    sym_q[sym_len++] = (SymKey){start_sym, 0, n};

    py_sym_nodes = PyList_New(0);
    py_item_nodes = PyList_New(0);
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
                    PyObject *stem = get_lattice_stem(lat_cells, e->m, e->stem_idx);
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
    clear_active_slots();
    free(sym_q);
    free(item_q);
    free(item_map);

    return Py_BuildValue("(OiNN)", Py_True, n, py_sym_nodes, py_item_nodes);

fail_dag:
    for (int s = 0; s < sym_len; s++) {
        g_sym_map[sym_map_idx(sym_q[s].sym, sym_q[s].i, sym_q[s].j)] = -1;
    }
    clear_active_slots();
    free(sym_q);
    free(item_q);
    free(item_map);
    Py_XDECREF(py_sym_nodes);
    Py_XDECREF(py_item_nodes);
    if (!PyErr_Occurred()) PyErr_NoMemory();
    return NULL;
}

/* ========================================================================
 * Hash-Consed SPPF DAG + Lazy K-Best Attribute Evaluator (parse_eval)
 * ========================================================================
 * Every distinct semantic value (non-tuple leaf object or n-ary tuple)
 * receives a canonical 32-bit `vid` in `ValTable`:
 *   - Non-tuple objects (`str`, etc.) are hashed ONCE via `PyObject_Hash`
 *     (O(1) cached `ob_shash` on `PyUnicode`) and compared via `Py_EQ`.
 *   - Tuples are stored purely as flat `uint32_t` arrays of child `vid`s
 *     with 0 `PyTuple` allocations during search; by structural induction,
 *     `val_a == val_b` in Python iff `vid_a == vid_b`.
 *   - `repr(vid)` is memoized in a flat UTF-8 arena (`repr_buf`), avoiding
 *     redundant recursive `PyObject_Repr` calls across shared sub-DAGs.
 *   - `PyTuple` objects are materialized lazily ONLY for surviving root IRs
 *     (or custom `OP_PY_CALL` fallbacks).
 */

#define VID_INVALID UINT32_MAX
#define VID_SKIP    (UINT32_MAX - 1U)

typedef struct {
    int edge_start;
    int edge_cnt;
} DagSpan;

typedef struct {
    int ri;
    int32_t iid; /* -1 for epsilon RHS */
} SymEdgeC;

typedef struct {
    int32_t prev_iid; /* -1 for dot == 1 */
    int is_term;
    int32_t csid;
    uint32_t stem_vid;
} ItemEdgeC;

typedef struct {
    int cost;
    uint32_t vid;
} CostVid;

typedef struct {
    uint8_t state; /* 0 = unvisited, 1 = visiting, 2 = done */
    uint8_t cnt;
    uint8_t dropped;  /* 이 노드에서 K-최선 절단으로 버린 후보가 있는가 (#245) */
    int drop_cost;    /* 버린 후보 비용의 최솟값 */
    CostVid vals[MAX_K];
} MemoNode;

static inline void note_drop(MemoNode *m, int c) {
    if (!m->dropped || c < m->drop_cost) {
        m->drop_cost = c;
        m->dropped = 1;
    }
}

typedef struct {
    int cost;
    int ri;
    int idx;
    uint32_t kids_vid;
} SymCand;

typedef struct {
    int cost;
    int seq;
    uint32_t pk_vid;
    uint32_t cv_vid;
} ItemCand;

typedef struct {
    uint32_t vid;
    const unsigned char *utf8;
    uint32_t ulen;
    int orig_idx;
} ReprSortItem;

typedef struct {
    uint8_t is_tup;
    uint8_t repr_ready;
    uint16_t arity;
    uint32_t tup_off;   /* index into tup_pool when is_tup */
    uint64_t hash;
    uint32_t repr_off;  /* index into repr_buf when repr_ready */
    uint32_t repr_len;
    PyObject *obj;      /* owned ref when !is_tup, or lazily materialized PyTuple when is_tup */
} ValEntry;

typedef struct {
    char *data;
    size_t len;
    size_t cap;
} StrBuf;

typedef struct {
    DagSpan *sym_dag;
    SymEdgeC *sym_edges;
    DagSpan *item_dag;
    ItemEdgeC *item_edges;
    MemoNode *memo_sym;
    MemoNode *memo_item;

    ValEntry *vals;
    uint32_t vals_len;
    uint32_t vals_cap;

    int32_t *ht_buckets; /* size ht_cap (power of 2), -1 = empty */
    uint32_t ht_cap;

    uint32_t *tup_pool;
    uint32_t tup_len;
    uint32_t tup_cap;

    unsigned char *repr_buf;
    uint32_t repr_len;
    uint32_t repr_cap;

    StrBuf sbuf;

    /* Pre-interned constant vids */
    uint32_t vid_empty;
    uint32_t vid_leaf;
    uint32_t vid_of;
    uint32_t vid_mod;
    uint32_t vid_gen;
    uint32_t vid_and;
    uint32_t vid_or;
    uint32_t vid_ADV;
    uint32_t vid_COND;
    uint32_t vid_EXC;
    uint32_t vid_OBJ;
    uint32_t vid_DAT;
    uint32_t vid_INS;
    uint32_t vid_NOM;
    uint32_t vid_TOP;
    uint32_t vid_COM;
    uint32_t vid_or_words[5];
    uint32_t rule_tag_vid[MAX_RULES];

    int err;
} EvalCtx;

static inline uint64_t mix64(uint64_t h) {
    h ^= h >> 30;
    h *= 0xbf58476d1ce4e5b9ULL;
    h ^= h >> 27;
    h *= 0x94d049bb133111ebULL;
    h ^= h >> 31;
    return h;
}

static inline uint64_t hash_tup_vids(const uint32_t *elems, uint16_t arity) {
    uint64_t h = 0x9e3779b97f4a7c15ULL ^ ((uint64_t)arity * 0x517cc1b727220a95ULL);
    for (uint16_t i = 0; i < arity; i++) {
        h = mix64(h ^ ((uint64_t)elems[i] + 0x9e3779b97f4a7c15ULL));
    }
    return h ? h : 1ULL;
}

static int sbuf_reserve(StrBuf *sb, size_t add) {
    if (sb->len + add <= sb->cap) return 0;
    size_t ncap = sb->cap ? sb->cap * 2 : 512;
    while (ncap < sb->len + add) ncap *= 2;
    char *nd = (char *)realloc(sb->data, ncap);
    if (!nd) return -1;
    sb->data = nd;
    sb->cap = ncap;
    return 0;
}

static inline int sbuf_put(StrBuf *sb, const char *s, size_t n) {
    if (n == 0) return 0;
    if (sbuf_reserve(sb, n) < 0) return -1;
    memcpy(sb->data + sb->len, s, n);
    sb->len += n;
    return 0;
}

static inline int sbuf_putc(StrBuf *sb, char c) {
    if (sbuf_reserve(sb, 1) < 0) return -1;
    sb->data[sb->len++] = c;
    return 0;
}

static int vt_rehash(EvalCtx *ctx, uint32_t ncap) {
    int32_t *nb = (int32_t *)malloc((size_t)ncap * sizeof(int32_t));
    if (!nb) {
        PyErr_NoMemory();
        ctx->err = 1;
        return -1;
    }
    memset(nb, -1, (size_t)ncap * sizeof(int32_t));
    uint32_t mask = ncap - 1U;
    for (uint32_t i = 0; i < ctx->vals_len; i++) {
        uint32_t slot = (uint32_t)ctx->vals[i].hash & mask;
        while (nb[slot] != -1) {
            slot = (slot + 1U) & mask;
        }
        nb[slot] = (int32_t)i;
    }
    free(ctx->ht_buckets);
    ctx->ht_buckets = nb;
    ctx->ht_cap = ncap;
    return 0;
}

static uint32_t vt_push_entry(EvalCtx *ctx, ValEntry ve) {
    if (ctx->vals_len >= ctx->vals_cap) {
        uint32_t ncap = ctx->vals_cap * 2U;
        ValEntry *nv = (ValEntry *)realloc(ctx->vals, (size_t)ncap * sizeof(ValEntry));
        if (!nv) {
            Py_XDECREF(ve.obj);
            PyErr_NoMemory();
            ctx->err = 1;
            return VID_INVALID;
        }
        ctx->vals = nv;
        ctx->vals_cap = ncap;
    }
    if ((ctx->vals_len + 1U) * 10U >= ctx->ht_cap * 7U) {
        if (vt_rehash(ctx, ctx->ht_cap * 2U) < 0) {
            Py_XDECREF(ve.obj);
            return VID_INVALID;
        }
    }
    uint32_t vid = ctx->vals_len++;
    ctx->vals[vid] = ve;
    uint32_t mask = ctx->ht_cap - 1U;
    uint32_t slot = (uint32_t)ve.hash & mask;
    while (ctx->ht_buckets[slot] != -1) {
        slot = (slot + 1U) & mask;
    }
    ctx->ht_buckets[slot] = (int32_t)vid;
    return vid;
}

static uint32_t vt_intern_tup(EvalCtx *ctx, const uint32_t *elems, uint16_t arity) {
    if (arity == 0) return ctx->vid_empty;
    uint64_t h = hash_tup_vids(elems, arity);
    uint32_t mask = ctx->ht_cap - 1U;
    uint32_t slot = (uint32_t)h & mask;
    while (ctx->ht_buckets[slot] != -1) {
        uint32_t cand = (uint32_t)ctx->ht_buckets[slot];
        ValEntry *ce = &ctx->vals[cand];
        if (ce->is_tup && ce->arity == arity && ce->hash == h) {
            if (memcmp(ctx->tup_pool + ce->tup_off, elems, (size_t)arity * sizeof(uint32_t)) == 0) {
                return cand;
            }
        }
        slot = (slot + 1U) & mask;
    }
    if (ctx->tup_len + (uint32_t)arity > ctx->tup_cap) {
        uint32_t ncap = ctx->tup_cap * 2U;
        while (ncap < ctx->tup_len + (uint32_t)arity) ncap *= 2U;
        uint32_t *np = (uint32_t *)realloc(ctx->tup_pool, (size_t)ncap * sizeof(uint32_t));
        if (!np) {
            PyErr_NoMemory();
            ctx->err = 1;
            return VID_INVALID;
        }
        ctx->tup_pool = np;
        ctx->tup_cap = ncap;
    }
    uint32_t off = ctx->tup_len;
    memcpy(ctx->tup_pool + off, elems, (size_t)arity * sizeof(uint32_t));
    ctx->tup_len += (uint32_t)arity;

    ValEntry ve;
    ve.is_tup = 1;
    ve.repr_ready = 0;
    ve.arity = arity;
    ve.tup_off = off;
    ve.hash = h;
    ve.repr_off = 0;
    ve.repr_len = 0;
    ve.obj = NULL;
    return vt_push_entry(ctx, ve);
}

static inline uint32_t vt_intern_tup1(EvalCtx *ctx, uint32_t a) {
    return vt_intern_tup(ctx, &a, 1);
}

static inline uint32_t vt_intern_tup2(EvalCtx *ctx, uint32_t a, uint32_t b) {
    uint32_t es[2] = {a, b};
    return vt_intern_tup(ctx, es, 2);
}

static inline uint32_t vt_intern_tup3(EvalCtx *ctx, uint32_t a, uint32_t b, uint32_t c) {
    uint32_t es[3] = {a, b, c};
    return vt_intern_tup(ctx, es, 3);
}

static uint32_t vt_tuple_append1(EvalCtx *ctx, uint32_t t0_vid, uint32_t elem_vid) {
    ValEntry *te = &ctx->vals[t0_vid];
    if (!te->is_tup) {
        return VID_SKIP; /* TypeError in Python: non-tuple + (elem,) */
    }
    uint16_t m = te->arity;
    if (m >= 4096) {
        PyErr_NoMemory();
        ctx->err = 1;
        return VID_INVALID;
    }
    uint32_t stack_buf[64];
    uint32_t *buf = (m + 1 <= 64) ? stack_buf : (uint32_t *)malloc((size_t)(m + 1) * sizeof(uint32_t));
    if (!buf) {
        PyErr_NoMemory();
        ctx->err = 1;
        return VID_INVALID;
    }
    if (m > 0) {
        memcpy(buf, ctx->tup_pool + te->tup_off, (size_t)m * sizeof(uint32_t));
    }
    buf[m] = elem_vid;
    uint32_t res = vt_intern_tup(ctx, buf, (uint16_t)(m + 1));
    if (buf != stack_buf) free(buf);
    return res;
}

/* Intern arbitrary PyObject (borrowed ref). Canonicalizes tuples into VAL_TUP. */
static uint32_t vt_intern_pyobj(EvalCtx *ctx, PyObject *obj) {
    if (PyTuple_CheckExact(obj)) {
        Py_ssize_t m = PyTuple_GET_SIZE(obj);
        if (m == 0) return ctx->vid_empty;
        if (m > 4096) {
            PyErr_NoMemory();
            ctx->err = 1;
            return VID_INVALID;
        }
        uint32_t stack_es[64];
        uint32_t *es = (m <= 64) ? stack_es : (uint32_t *)malloc((size_t)m * sizeof(uint32_t));
        if (!es) {
            PyErr_NoMemory();
            ctx->err = 1;
            return VID_INVALID;
        }
        for (Py_ssize_t i = 0; i < m; i++) {
            uint32_t cv = vt_intern_pyobj(ctx, PyTuple_GET_ITEM(obj, i));
            if (cv == VID_INVALID) {
                if (es != stack_es) free(es);
                return VID_INVALID;
            }
            es[i] = cv;
        }
        uint32_t r = vt_intern_tup(ctx, es, (uint16_t)m);
        if (es != stack_es) free(es);
        return r;
    }

    Py_hash_t ph = PyObject_Hash(obj);
    if (ph == -1 && PyErr_Occurred()) {
        ctx->err = 1;
        return VID_INVALID;
    }
    uint64_t h = mix64((uint64_t)ph ^ 0xa0761d6478bd642fULL);
    if (!h) h = 2ULL;

    uint32_t mask = ctx->ht_cap - 1U;
    uint32_t slot = (uint32_t)h & mask;
    while (ctx->ht_buckets[slot] != -1) {
        uint32_t cand = (uint32_t)ctx->ht_buckets[slot];
        ValEntry *ce = &ctx->vals[cand];
        if (!ce->is_tup && ce->hash == h) {
            if (ce->obj == obj) return cand;
            int eq = PyObject_RichCompareBool(ce->obj, obj, Py_EQ);
            if (eq < 0) {
                ctx->err = 1;
                return VID_INVALID;
            }
            if (eq > 0) return cand;
        }
        slot = (slot + 1U) & mask;
    }

    Py_INCREF(obj);
    ValEntry ve;
    ve.is_tup = 0;
    ve.repr_ready = 0;
    ve.arity = 0;
    ve.tup_off = 0;
    ve.hash = h;
    ve.repr_off = 0;
    ve.repr_len = 0;
    ve.obj = obj;
    return vt_push_entry(ctx, ve);
}

/* Materialize PyObject* for vid (returns borrowed reference owned by ValEntry). */
static PyObject *vt_materialize(EvalCtx *ctx, uint32_t vid) {
    if (ctx->vals[vid].obj) return ctx->vals[vid].obj;
    uint16_t arity = ctx->vals[vid].arity;
    uint32_t off = ctx->vals[vid].tup_off;
    PyObject *t = PyTuple_New(arity);
    if (!t) {
        ctx->err = 1;
        return NULL;
    }
    for (uint16_t i = 0; i < arity; i++) {
        uint32_t cvid = ctx->tup_pool[off + i];
        PyObject *child = vt_materialize(ctx, cvid);
        if (!child) {
            Py_DECREF(t);
            return NULL;
        }
        Py_INCREF(child);
        PyTuple_SET_ITEM(t, i, child);
    }
    ctx->vals[vid].obj = t;
    return t;
}

static int repr_reserve(EvalCtx *ctx, uint32_t add) {
    if (ctx->repr_len + add <= ctx->repr_cap) return 0;
    uint32_t ncap = ctx->repr_cap ? ctx->repr_cap * 2U : 8192U;
    while (ncap < ctx->repr_len + add) ncap *= 2U;
    unsigned char *nb = (unsigned char *)realloc(ctx->repr_buf, (size_t)ncap);
    if (!nb) {
        PyErr_NoMemory();
        ctx->err = 1;
        return -1;
    }
    ctx->repr_buf = nb;
    ctx->repr_cap = ncap;
    return 0;
}

/* Compute & memoize exact Python repr UTF-8 bytes of `vid` in `ctx->repr_buf`. */
static int vt_ensure_repr(EvalCtx *ctx, uint32_t vid) {
    if (ctx->vals[vid].repr_ready) return 0;
    if (!ctx->vals[vid].is_tup) {
        PyObject *r = PyObject_Repr(ctx->vals[vid].obj);
        if (!r) { ctx->err = 1; return -1; }
        Py_ssize_t ulen = 0;
        const char *u = PyUnicode_AsUTF8AndSize(r, &ulen);
        if (!u || ulen < 0 || (uint64_t)ulen > UINT32_MAX) {
            Py_DECREF(r);
            ctx->err = 1;
            return -1;
        }
        if (repr_reserve(ctx, (uint32_t)ulen) < 0) {
            Py_DECREF(r);
            return -1;
        }
        uint32_t off = ctx->repr_len;
        if (ulen > 0) memcpy(ctx->repr_buf + off, u, (size_t)ulen);
        ctx->repr_len += (uint32_t)ulen;
        Py_DECREF(r);
        ctx->vals[vid].repr_off = off;
        ctx->vals[vid].repr_len = (uint32_t)ulen;
        ctx->vals[vid].repr_ready = 1;
        return 0;
    }

    uint16_t arity = ctx->vals[vid].arity;
    if (arity == 0) {
        if (repr_reserve(ctx, 2) < 0) return -1;
        uint32_t off = ctx->repr_len;
        ctx->repr_buf[off] = '(';
        ctx->repr_buf[off + 1] = ')';
        ctx->repr_len += 2;
        ctx->vals[vid].repr_off = off;
        ctx->vals[vid].repr_len = 2;
        ctx->vals[vid].repr_ready = 1;
        return 0;
    }

    uint32_t toff = ctx->vals[vid].tup_off;
    for (uint16_t i = 0; i < arity; i++) {
        uint32_t cvid = ctx->tup_pool[toff + i];
        if (vt_ensure_repr(ctx, cvid) < 0) return -1;
    }

    uint64_t total = (arity == 1) ? 3ULL : (2ULL + 2ULL * (uint64_t)(arity - 1));
    for (uint16_t i = 0; i < arity; i++) {
        uint32_t cvid = ctx->tup_pool[toff + i];
        total += ctx->vals[cvid].repr_len;
    }
    if (total > UINT32_MAX || repr_reserve(ctx, (uint32_t)total) < 0) {
        if (!PyErr_Occurred()) PyErr_NoMemory();
        ctx->err = 1;
        return -1;
    }

    uint32_t dst_off = ctx->repr_len;
    uint32_t cur = dst_off;
    ctx->repr_buf[cur++] = '(';
    for (uint16_t i = 0; i < arity; i++) {
        if (i > 0) {
            ctx->repr_buf[cur++] = ',';
            ctx->repr_buf[cur++] = ' ';
        }
        uint32_t cvid = ctx->tup_pool[toff + i];
        uint32_t clen = ctx->vals[cvid].repr_len;
        uint32_t coff = ctx->vals[cvid].repr_off;
        if (clen > 0) {
            /* Both src and dst live inside ctx->repr_buf (non-overlapping since coff < dst_off) */
            memmove(ctx->repr_buf + cur, ctx->repr_buf + coff, (size_t)clen);
            cur += clen;
        }
    }
    if (arity == 1) {
        ctx->repr_buf[cur++] = ',';
    }
    ctx->repr_buf[cur++] = ')';
    ctx->repr_len = cur;
    ctx->vals[vid].repr_off = dst_off;
    ctx->vals[vid].repr_len = (uint32_t)total;
    ctx->vals[vid].repr_ready = 1;
    return 0;
}

/* ========================================================================
 * C-native np_str / batchim / josa / arg_text on hash-consed vids
 * ======================================================================== */

static inline int batchim_last_utf8(const char *s, size_t len) {
    if (len == 0) return 0; /* matches Python: `batchim(t[-1]) if t else 0` */
    size_t i = len - 1;
    while (i > 0 && ((unsigned char)s[i] & 0xC0U) == 0x80U) {
        i--;
    }
    unsigned char c0 = (unsigned char)s[i];
    uint32_t cp = 0;
    size_t rem = len - i;
    if (c0 < 0x80U) {
        return -1;
    } else if ((c0 & 0xF0U) == 0xE0U && rem == 3) {
        cp = ((uint32_t)(c0 & 0x0FU) << 12) |
             ((uint32_t)((unsigned char)s[i + 1] & 0x3FU) << 6) |
             (uint32_t)((unsigned char)s[i + 2] & 0x3FU);
    } else {
        return -1;
    }
    if (cp >= 0xAC00U && cp < 0xAC00U + 11172U) {
        return (int)((cp - 0xAC00U) % 28U);
    }
    return -1;
}

static int append_vid_as_str(EvalCtx *ctx, StrBuf *sb, uint32_t vid, int require_unicode) {
    ValEntry *ve = &ctx->vals[vid];
    if (!ve->is_tup && PyUnicode_Check(ve->obj)) {
        Py_ssize_t n = 0;
        const char *u = PyUnicode_AsUTF8AndSize(ve->obj, &n);
        if (!u) { ctx->err = 1; return -1; }
        if (sbuf_put(sb, u, (size_t)n) < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
        return 0;
    }
    if (require_unicode) {
        return 1; /* TypeError in Python string concatenation / join -> skip rule */
    }
    PyObject *o = vt_materialize(ctx, vid);
    if (!o) return -1;
    PyObject *so = PyObject_Str(o);
    if (!so) { ctx->err = 1; return -1; }
    Py_ssize_t n = 0;
    const char *u = PyUnicode_AsUTF8AndSize(so, &n);
    if (!u) { Py_DECREF(so); ctx->err = 1; return -1; }
    int rc = sbuf_put(sb, u, (size_t)n);
    Py_DECREF(so);
    if (rc < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
    return 0;
}

/*
 * Appends `np_str(vid)` to `sb`.
 * Returns:
 *   0 on success
 *   1 if rule raises IndexError/TypeError (caught & skipped in eval_sym)
 *  -1 on fatal error / OOM (ctx->err == 1)
 */
static int np_str_to_buf(EvalCtx *ctx, StrBuf *sb, uint32_t vid, int top_require_str) {
    ValEntry *ve = &ctx->vals[vid];
    if (ve->is_tup) {
        if (ve->arity == 0) return 1; /* v[0] raises IndexError */
        uint32_t toff = ve->tup_off;
        uint32_t t0 = ctx->tup_pool[toff];
        if (t0 == ctx->vid_leaf) {
            if (ve->arity < 2) return 1;
            return append_vid_as_str(ctx, sb, ctx->tup_pool[toff + 1], top_require_str);
        }
        if (t0 == ctx->vid_of) {
            if (ve->arity < 3) return 1;
            uint32_t v1 = ctx->tup_pool[toff + 1];
            uint32_t v2 = ctx->tup_pool[toff + 2];
            ValEntry *ve1 = &ctx->vals[v1];
            int bracket = 0;
            if (ve1->is_tup) {
                if (ve1->arity == 0) return 1; /* v1[0] raises IndexError */
                uint32_t v1_0 = ctx->tup_pool[ve1->tup_off];
                if (v1_0 == ctx->vid_and || v1_0 == ctx->vid_or) bracket = 1;
            }
            if (bracket && sbuf_putc(sb, '[') < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            int rc = np_str_to_buf(ctx, sb, v1, 0);
            if (rc != 0) return rc;
            if (bracket) {
                if (sbuf_put(sb, "]\xec\x9d\x98 ", 5) < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            } else {
                if (sbuf_put(sb, "\xec\x9d\x98 ", 4) < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            }
            return np_str_to_buf(ctx, sb, v2, 0);
        }
        if (t0 == ctx->vid_and || t0 == ctx->vid_or) {
            const char *sep = (t0 == ctx->vid_and) ? " \xeb\xb0\x8f " : " \xeb\x98\x90\xeb\x8a\x94 ";
            size_t sep_len = (t0 == ctx->vid_and) ? 5 : 8;
            if (sbuf_putc(sb, '(') < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            for (uint16_t j = 1; j < ve->arity; j++) {
                if (j > 1 && sbuf_put(sb, sep, sep_len) < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
                int rc = np_str_to_buf(ctx, sb, ctx->tup_pool[toff + j], 1);
                if (rc != 0) return rc;
            }
            if (sbuf_putc(sb, ')') < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            return 0;
        }
        if (t0 == ctx->vid_mod) {
            if (ve->arity < 3) return 1;
            int rc = append_vid_as_str(ctx, sb, ctx->tup_pool[toff + 1], 0);
            if (rc != 0) return rc;
            if (sbuf_putc(sb, ' ') < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            return np_str_to_buf(ctx, sb, ctx->tup_pool[toff + 2], 0);
        }
    }
    return append_vid_as_str(ctx, sb, vid, 0);
}

static int arg_text_to_buf(EvalCtx *ctx, StrBuf *sb, uint32_t a_vid) {
    ValEntry *ae = &ctx->vals[a_vid];
    if (ae->is_tup && ae->arity == 2) {
        uint32_t k_vid = ctx->tup_pool[ae->tup_off];
        uint32_t v_vid = ctx->tup_pool[ae->tup_off + 1];
        ValEntry *ke = &ctx->vals[k_vid];
        if (!ke->is_tup && PyUnicode_Check(ke->obj)) {
            if (k_vid == ctx->vid_ADV) {
                return append_vid_as_str(ctx, sb, v_vid, 1);
            }
            size_t start_pos = sb->len;
            int rc = np_str_to_buf(ctx, sb, v_vid, 1);
            if (rc != 0) return rc;
            int b = batchim_last_utf8(sb->data + start_pos, sb->len - start_pos);
            int has = (b > 0);
            const char *js = "";
            size_t jlen = 0;
            if (k_vid == ctx->vid_OBJ) {
                js = has ? "\xec\x9d\x84" : "\xeb\xa5\xbc"; jlen = 3;
            } else if (k_vid == ctx->vid_DAT) {
                js = "\xec\x97\x90"; jlen = 3;
            } else if (k_vid == ctx->vid_INS) {
                if (has && b != 8) { js = "\xec\x9c\xbc\xeb\xa1\x9c"; jlen = 6; }
                else { js = "\xeb\xa1\x9c"; jlen = 3; }
            } else if (k_vid == ctx->vid_NOM) {
                js = has ? "\xec\x9d\xb4" : "\xea\xb0\x80"; jlen = 3;
            } else if (k_vid == ctx->vid_TOP) {
                js = has ? "\xec\x9d\x80" : "\xeb\x8a\x94"; jlen = 3;
            } else if (k_vid == ctx->vid_COM) {
                js = has ? "\xea\xb3\xbc" : "\xec\x99\x80"; jlen = 3;
            }
            if (jlen > 0 && sbuf_put(sb, js, jlen) < 0) { PyErr_NoMemory(); ctx->err = 1; return -1; }
            return 0;
        }
    }
    return np_str_to_buf(ctx, sb, a_vid, 1);
}

/* Format `" ".join(arg_text(a) for a in args_vid) + " " + tail_vid` and intern as PyUnicode vid. */
static uint32_t build_args_tail_str_vid(EvalCtx *ctx, uint32_t args_vid, uint32_t tail_vid) {
    ValEntry *ae = &ctx->vals[args_vid];
    if (!ae->is_tup) return VID_SKIP;
    uint16_t alen = ae->arity;
    uint32_t aoff = ae->tup_off;
    StrBuf *sb = &ctx->sbuf;
    sb->len = 0;
    for (uint16_t i = 0; i < alen; i++) {
        if (i > 0 && sbuf_putc(sb, ' ') < 0) { PyErr_NoMemory(); ctx->err = 1; return VID_INVALID; }
        int rc = arg_text_to_buf(ctx, sb, ctx->tup_pool[aoff + i]);
        if (rc > 0) return VID_SKIP;
        if (rc < 0) return VID_INVALID;
    }
    if (sbuf_putc(sb, ' ') < 0) { PyErr_NoMemory(); ctx->err = 1; return VID_INVALID; }
    int trc = append_vid_as_str(ctx, sb, tail_vid, 1);
    if (trc > 0) return VID_SKIP;
    if (trc < 0) return VID_INVALID;

    PyObject *s = PyUnicode_FromStringAndSize(sb->data, (Py_ssize_t)sb->len);
    if (!s) { ctx->err = 1; return VID_INVALID; }
    uint32_t svid = vt_intern_pyobj(ctx, s);
    Py_DECREF(s);
    return svid;
}

static inline int is_or_vid(const EvalCtx *ctx, uint32_t w_vid) {
    for (int i = 0; i < 5; i++) {
        if (w_vid == ctx->vid_or_words[i]) return 1;
    }
    return 0;
}

/*
 * Apply semantic rule `ri` to tuple `kids_vid`.
 * Returns:
 *   valid `vid` on success
 *   VID_SKIP if Python KeyError/IndexError/TypeError would be caught & ignored
 *   VID_INVALID on fatal exception / OOM (`ctx->err == 1`)
 */
static uint32_t apply_sem_vid(EvalCtx *ctx, int ri, uint32_t kids_vid) {
    int op = g_rule_op[ri];
    ValEntry *ke = &ctx->vals[kids_vid];
    uint16_t klen = ke->arity;
    uint32_t koff = ke->tup_off;

    switch (op) {
        case OP_EMPTY:
            return ctx->vid_empty;
        case OP_ID1:
            if (klen == 1) return ctx->tup_pool[koff];
            return kids_vid;
        case OP_TAG1:
            if (klen < 1) return VID_SKIP;
            return vt_intern_tup2(ctx, ctx->rule_tag_vid[ri], ctx->tup_pool[koff]);
        case OP_TAG2:
            if (klen < 2) return VID_SKIP;
            return vt_intern_tup3(ctx, ctx->rule_tag_vid[ri], ctx->tup_pool[koff], ctx->tup_pool[koff + 1]);
        case OP_CONS:
            if (klen < 2) return VID_SKIP;
            return vt_tuple_append1(ctx, ctx->tup_pool[koff], ctx->tup_pool[koff + 1]);
        case OP_PRE_TAG: {
            if (klen < 2) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            uint32_t pair_vid = vt_intern_tup2(ctx, ctx->rule_tag_vid[ri], k1);
            if (pair_vid == VID_INVALID) return VID_INVALID;
            return vt_tuple_append1(ctx, k0, pair_vid);
        }
        case OP_NP_HEAD: {
            if (klen < 2) return VID_SKIP;
            uint32_t pre_vid = ctx->tup_pool[koff];
            uint32_t head_vid = ctx->tup_pool[koff + 1];
            if (!ctx->vals[pre_vid].is_tup) return VID_SKIP;
            uint16_t plen = ctx->vals[pre_vid].arity;
            uint32_t stack_ps[64];
            uint32_t *ps = (plen <= 64) ? stack_ps : (uint32_t *)malloc((size_t)plen * sizeof(uint32_t));
            if (!ps) { PyErr_NoMemory(); ctx->err = 1; return VID_INVALID; }
            if (plen > 0) {
                memcpy(ps, ctx->tup_pool + ctx->vals[pre_vid].tup_off, (size_t)plen * sizeof(uint32_t));
            }
            uint32_t v_vid = vt_intern_tup2(ctx, ctx->vid_leaf, head_vid);
            if (v_vid == VID_INVALID) {
                if (ps != stack_ps) free(ps);
                return VID_INVALID;
            }
            for (int idx = (int)plen - 1; idx >= 0; idx--) {
                uint32_t p_vid = ps[idx];
                ValEntry *pe = &ctx->vals[p_vid];
                if (!pe->is_tup || pe->arity < 2) {
                    if (ps != stack_ps) free(ps);
                    return VID_SKIP;
                }
                uint32_t ptag = ctx->tup_pool[pe->tup_off];
                uint32_t p1 = ctx->tup_pool[pe->tup_off + 1];
                uint32_t op_tag = (ptag == ctx->vid_gen) ? ctx->vid_of : ctx->vid_mod;
                v_vid = vt_intern_tup3(ctx, op_tag, p1, v_vid);
                if (v_vid == VID_INVALID) {
                    if (ps != stack_ps) free(ps);
                    return VID_INVALID;
                }
            }
            if (ps != stack_ps) free(ps);
            return v_vid;
        }
        case OP_NP_CONJ: {
            if (klen < 3) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            uint32_t k2 = ctx->tup_pool[koff + 2];
            uint32_t op_vid = is_or_vid(ctx, k1) ? ctx->vid_or : ctx->vid_and;
            return vt_intern_tup3(ctx, op_vid, k0, k2);
        }
        case OP_RELCL: {
            if (klen < 2) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            if (k0 == ctx->vid_empty) return k1;
            return build_args_tail_str_vid(ctx, k0, k1);
        }
        case OP_ADV: {
            if (klen < 2) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            if (k0 == ctx->vid_empty) {
                return vt_intern_tup2(ctx, ctx->vid_ADV, k1);
            }
            uint32_t svid = build_args_tail_str_vid(ctx, k0, k1);
            if (svid == VID_INVALID || svid == VID_SKIP) return svid;
            return vt_intern_tup2(ctx, ctx->vid_ADV, svid);
        }
        case OP_CONDV: {
            if (klen < 2) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            uint32_t svid = build_args_tail_str_vid(ctx, k0, k1);
            if (svid == VID_INVALID || svid == VID_SKIP) return svid;
            uint32_t leaf_vid = vt_intern_tup2(ctx, ctx->vid_leaf, svid);
            if (leaf_vid == VID_INVALID) return VID_INVALID;
            return vt_intern_tup2(ctx, ctx->vid_COND, leaf_vid);
        }
        case OP_EXC: {
            if (klen < 2) return VID_SKIP;
            uint32_t k0 = ctx->tup_pool[koff];
            uint32_t k1 = ctx->tup_pool[koff + 1];
            uint32_t svid = build_args_tail_str_vid(ctx, k0, k1);
            if (svid == VID_INVALID || svid == VID_SKIP) return svid;
            return vt_intern_tup2(ctx, ctx->vid_EXC, svid);
        }
        default: {
            PyObject *kids_obj = vt_materialize(ctx, kids_vid);
            if (!kids_obj) return VID_INVALID;
            PyObject *res = PyObject_CallOneArg(g_rule_fn[ri], kids_obj);
            if (!res) {
                if (PyErr_ExceptionMatches(PyExc_KeyError) ||
                    PyErr_ExceptionMatches(PyExc_IndexError) ||
                    PyErr_ExceptionMatches(PyExc_TypeError)) {
                    PyErr_Clear();
                    return VID_SKIP;
                }
                ctx->err = 1;
                return VID_INVALID;
            }
            uint32_t rvid = vt_intern_pyobj(ctx, res);
            Py_DECREF(res);
            return rvid;
        }
    }
}

static int cmp_sym_cand(const void *a, const void *b) {
    const SymCand *x = (const SymCand *)a;
    const SymCand *y = (const SymCand *)b;
    if (x->cost != y->cost) return (x->cost < y->cost) ? -1 : 1;
    if (x->ri != y->ri) return (x->ri < y->ri) ? -1 : 1;
    if (x->idx != y->idx) return (x->idx < y->idx) ? -1 : 1;
    return 0;
}

static int cmp_item_cand(const void *a, const void *b) {
    const ItemCand *x = (const ItemCand *)a;
    const ItemCand *y = (const ItemCand *)b;
    if (x->cost != y->cost) return (x->cost < y->cost) ? -1 : 1;
    if (x->seq != y->seq) return (x->seq < y->seq) ? -1 : 1;
    return 0;
}

static int cmp_repr_item(const void *a, const void *b) {
    const ReprSortItem *x = (const ReprSortItem *)a;
    const ReprSortItem *y = (const ReprSortItem *)b;
    uint32_t min_len = (x->ulen < y->ulen) ? x->ulen : y->ulen;
    int mc = (min_len > 0) ? memcmp(x->utf8, y->utf8, (size_t)min_len) : 0;
    if (mc != 0) return (mc < 0) ? -1 : 1;
    if (x->ulen != y->ulen) return (x->ulen < y->ulen) ? -1 : 1;
    return (x->orig_idx < y->orig_idx) ? -1 : (x->orig_idx > y->orig_idx);
}

static void finalize_top_k(EvalCtx *ctx, CostVid *uniq, int uniq_len, int sort_ties, MemoNode *dst) {
    if (uniq_len == 0) {
        dst->cnt = 0;
        return;
    }
    if (uniq_len == 1) {
        dst->vals[0] = uniq[0];
        dst->cnt = 1;
        return;
    }
    if (uniq_len <= g_top_k && !sort_ties) {
        for (int i = 0; i < uniq_len; i++) {
            dst->vals[i] = uniq[i];
        }
        dst->cnt = (uint8_t)uniq_len;
        return;
    }
    if (uniq_len > g_top_k) {
        note_drop(dst, uniq[g_top_k].cost);  /* uniq 는 비용 오름차순: 남는 K 개 다음 값이 버린 값 가운데 가장 싸다 */
    }

    int out_cnt = 0;
    int bstart = 0;
    while (bstart < uniq_len && out_cnt < g_top_k && !ctx->err) {
        int cur_c = uniq[bstart].cost;
        int bend = bstart + 1;
        while (bend < uniq_len && uniq[bend].cost == cur_c) {
            bend++;
        }
        int blen = bend - bstart;
        int rem = g_top_k - out_cnt;
        if (blen == 1 || (!sort_ties && blen <= rem)) {
            for (int x = bstart; x < bend; x++) {
                dst->vals[out_cnt++] = uniq[x];
            }
        } else {
            for (int i = 0; i < blen; i++) {
                if (vt_ensure_repr(ctx, uniq[bstart + i].vid) < 0) {
                    dst->cnt = 0;
                    return;
                }
            }
            ReprSortItem stack_buf[64];
            ReprSortItem *rbuf = (blen <= 64)
                ? stack_buf
                : (ReprSortItem *)malloc((size_t)blen * sizeof(ReprSortItem));
            if (!rbuf) {
                PyErr_NoMemory();
                ctx->err = 1;
                dst->cnt = 0;
                return;
            }
            for (int i = 0; i < blen; i++) {
                uint32_t v = uniq[bstart + i].vid;
                rbuf[i].vid = v;
                rbuf[i].utf8 = ctx->repr_buf + ctx->vals[v].repr_off;
                rbuf[i].ulen = ctx->vals[v].repr_len;
                rbuf[i].orig_idx = i;
            }
            qsort(rbuf, (size_t)blen, sizeof(ReprSortItem), cmp_repr_item);
            int take = (blen < rem) ? blen : rem;
            for (int i = 0; i < take; i++) {
                dst->vals[out_cnt].cost = cur_c;
                dst->vals[out_cnt].vid = rbuf[i].vid;
                out_cnt++;
            }
            if (rbuf != stack_buf) free(rbuf);
        }
        bstart = bend;
    }
    dst->cnt = (uint8_t)out_cnt;
}

/* Fast open-addressed 32-bit `vid` set for per-node candidate deduplication. */
typedef struct {
    uint32_t *slots;
    uint32_t cap;
    uint32_t len;
    uint32_t stack_slots[128];
} VidSet;

static inline void vidset_init(VidSet *vs) {
    vs->slots = vs->stack_slots;
    vs->cap = 128;
    vs->len = 0;
    memset(vs->stack_slots, 0xFF, sizeof(vs->stack_slots));
}

static inline void vidset_free(VidSet *vs) {
    if (vs->slots != vs->stack_slots) free(vs->slots);
}

/* Returns 1 if newly inserted, 0 if already present, -1 on OOM. */
static int vidset_insert(VidSet *vs, uint32_t vid) {
    if ((vs->len + 1U) * 10U >= vs->cap * 7U) {
        uint32_t ncap = vs->cap * 2U;
        uint32_t *ns = (uint32_t *)malloc((size_t)ncap * sizeof(uint32_t));
        if (!ns) return -1;
        memset(ns, 0xFF, (size_t)ncap * sizeof(uint32_t));
        uint32_t nmask = ncap - 1U;
        for (uint32_t i = 0; i < vs->cap; i++) {
            uint32_t old = vs->slots[i];
            if (old != VID_INVALID) {
                uint32_t s = (old * 2654435761U) & nmask;
                while (ns[s] != VID_INVALID) s = (s + 1U) & nmask;
                ns[s] = old;
            }
        }
        if (vs->slots != vs->stack_slots) free(vs->slots);
        vs->slots = ns;
        vs->cap = ncap;
    }
    uint32_t mask = vs->cap - 1U;
    uint32_t s = (vid * 2654435761U) & mask;
    while (vs->slots[s] != VID_INVALID) {
        if (vs->slots[s] == vid) return 0;
        s = (s + 1U) & mask;
    }
    vs->slots[s] = vid;
    vs->len++;
    return 1;
}

static MemoNode *eval_sym_c(EvalCtx *ctx, int32_t sid);
static MemoNode *eval_item_c(EvalCtx *ctx, int32_t iid);

static MemoNode *eval_item_c(EvalCtx *ctx, int32_t iid) {
    MemoNode *m = &ctx->memo_item[iid];
    if (m->state != 0 || ctx->err) return m;
    m->state = 1;
    m->cnt = 0;

    DagSpan sp = ctx->item_dag[iid];
    if (sp.edge_cnt == 1) {
        ItemEdgeC e = ctx->item_edges[sp.edge_start];
        if (e.prev_iid == -1) {
            if (e.is_term) {
                uint32_t t = vt_intern_tup1(ctx, e.stem_vid);
                if (t == VID_INVALID) { m->state = 2; return m; }
                m->vals[0].cost = 0;
                m->vals[0].vid = t;
                m->cnt = 1;
            } else {
                MemoNode *ch = eval_sym_c(ctx, e.csid);
                if (ctx->err) { m->state = 2; return m; }
                for (int u = 0; u < ch->cnt; u++) {
                    uint32_t t = vt_intern_tup1(ctx, ch->vals[u].vid);
                    if (t == VID_INVALID) break;
                    m->vals[m->cnt].cost = ch->vals[u].cost;
                    m->vals[m->cnt].vid = t;
                    m->cnt++;
                }
            }
            m->state = 2;
            return m;
        } else {
            MemoNode *prev = eval_item_c(ctx, e.prev_iid);
            if (ctx->err || prev->cnt == 0) { m->state = 2; return m; }
            if (e.is_term) {
                for (int u = 0; u < prev->cnt; u++) {
                    uint32_t t = vt_tuple_append1(ctx, prev->vals[u].vid, e.stem_vid);
                    if (t == VID_INVALID) break;
                    if (t == VID_SKIP) continue;
                    m->vals[m->cnt].cost = prev->vals[u].cost;
                    m->vals[m->cnt].vid = t;
                    m->cnt++;
                }
                m->state = 2;
                return m;
            } else {
                MemoNode *ch = eval_sym_c(ctx, e.csid);
                if (ctx->err || ch->cnt == 0) { m->state = 2; return m; }
                if (prev->cnt == 1) {
                    int pc = prev->vals[0].cost;
                    uint32_t pk = prev->vals[0].vid;
                    for (int v = 0; v < ch->cnt; v++) {
                        uint32_t t = vt_tuple_append1(ctx, pk, ch->vals[v].vid);
                        if (t == VID_INVALID) break;
                        if (t == VID_SKIP) continue;
                        m->vals[m->cnt].cost = pc + ch->vals[v].cost;
                        m->vals[m->cnt].vid = t;
                        m->cnt++;
                    }
                    m->state = 2;
                    return m;
                } else if (ch->cnt == 1) {
                    int cc = ch->vals[0].cost;
                    uint32_t cv = ch->vals[0].vid;
                    for (int u = 0; u < prev->cnt; u++) {
                        uint32_t t = vt_tuple_append1(ctx, prev->vals[u].vid, cv);
                        if (t == VID_INVALID) break;
                        if (t == VID_SKIP) continue;
                        m->vals[m->cnt].cost = prev->vals[u].cost + cc;
                        m->vals[m->cnt].vid = t;
                        m->cnt++;
                    }
                    m->state = 2;
                    return m;
                }
            }
        }
    }

    ItemCand stack_cands[256];
    ItemCand *cands = stack_cands;
    int cands_cap = 256, cands_len = 0, seq = 0;

    for (int ei = 0; ei < sp.edge_cnt; ei++) {
        ItemEdgeC e = ctx->item_edges[sp.edge_start + ei];
        int p_cnt;
        CostVid eps_cv = {0, ctx->vid_empty};
        CostVid *p_vals;
        if (e.prev_iid == -1) {
            p_cnt = 1;
            p_vals = &eps_cv;
        } else {
            MemoNode *prev = eval_item_c(ctx, e.prev_iid);
            if (ctx->err) goto cleanup_item_cands;
            if (prev->cnt == 0) continue;
            p_cnt = prev->cnt;
            p_vals = prev->vals;
        }

        int c_cnt;
        CostVid term_cv;
        CostVid *c_vals;
        if (e.is_term) {
            term_cv.cost = 0;
            term_cv.vid = e.stem_vid;
            c_cnt = 1;
            c_vals = &term_cv;
        } else {
            MemoNode *ch = eval_sym_c(ctx, e.csid);
            if (ctx->err) goto cleanup_item_cands;
            if (ch->cnt == 0) continue;
            c_cnt = ch->cnt;
            c_vals = ch->vals;
        }

        for (int u = 0; u < p_cnt; u++) {
            for (int v = 0; v < c_cnt; v++) {
                if (cands_len >= cands_cap) {
                    int ncap = cands_cap * 2;
                    ItemCand *nc = (cands == stack_cands)
                        ? (ItemCand *)malloc((size_t)ncap * sizeof(ItemCand))
                        : (ItemCand *)realloc(cands, (size_t)ncap * sizeof(ItemCand));
                    if (!nc) { PyErr_NoMemory(); ctx->err = 1; goto cleanup_item_cands; }
                    if (cands == stack_cands) memcpy(nc, stack_cands, (size_t)cands_len * sizeof(ItemCand));
                    cands = nc;
                    cands_cap = ncap;
                }
                cands[cands_len].cost = p_vals[u].cost + c_vals[v].cost;
                cands[cands_len].seq = seq++;
                cands[cands_len].pk_vid = p_vals[u].vid;
                cands[cands_len].cv_vid = c_vals[v].vid;
                cands_len++;
            }
        }
    }

    if (cands_len == 0) goto cleanup_item_cands;
    if (cands_len > 1) {
        qsort(cands, (size_t)cands_len, sizeof(ItemCand), cmp_item_cand);
    }

    VidSet seen;
    vidset_init(&seen);

    CostVid stack_uniq[64];
    CostVid *uniq = stack_uniq;
    int uniq_cap = 64, uniq_len = 0;
    int kth_set = 0, kth = 0;

    for (int i = 0; i < cands_len; i++) {
        int c = cands[i].cost;
        if (kth_set && c > kth) { note_drop(m, c); break; }
        uint32_t t = vt_tuple_append1(ctx, cands[i].pk_vid, cands[i].cv_vid);
        if (t == VID_INVALID) break;
        if (t == VID_SKIP) continue;
        int ins = vidset_insert(&seen, t);
        if (ins < 0) { PyErr_NoMemory(); ctx->err = 1; break; }
        if (ins > 0) {
            if (uniq_len >= uniq_cap) {
                int ncap = uniq_cap * 2;
                CostVid *nu = (uniq == stack_uniq)
                    ? (CostVid *)malloc((size_t)ncap * sizeof(CostVid))
                    : (CostVid *)realloc(uniq, (size_t)ncap * sizeof(CostVid));
                if (!nu) { PyErr_NoMemory(); ctx->err = 1; break; }
                if (uniq == stack_uniq) memcpy(nu, stack_uniq, (size_t)uniq_len * sizeof(CostVid));
                uniq = nu;
                uniq_cap = ncap;
            }
            uniq[uniq_len].cost = c;
            uniq[uniq_len].vid = t;
            uniq_len++;
            if (uniq_len == g_top_k && !kth_set) {
                kth = c;
                kth_set = 1;
            }
        }
    }
    vidset_free(&seen);

    if (!ctx->err) {
        finalize_top_k(ctx, uniq, uniq_len, 0, m);
    }
    if (uniq != stack_uniq) free(uniq);

cleanup_item_cands:
    if (cands != stack_cands) free(cands);
    m->state = 2;
    return m;
}

static MemoNode *eval_sym_c(EvalCtx *ctx, int32_t sid) {
    MemoNode *m = &ctx->memo_sym[sid];
    if (m->state != 0 || ctx->err) return m;
    m->state = 1;
    m->cnt = 0;

    DagSpan sp = ctx->sym_dag[sid];

    if (sp.edge_cnt == 1) {
        SymEdgeC e = ctx->sym_edges[sp.edge_start];
        int rc = g_rule_cost[e.ri];
        if (e.iid == -1) {
            uint32_t v = apply_sem_vid(ctx, e.ri, ctx->vid_empty);
            if (v != VID_INVALID && v != VID_SKIP) {
                m->vals[0].cost = rc;
                m->vals[0].vid = v;
                m->cnt = 1;
            }
            m->state = 2;
            return m;
        }
        MemoNode *iv = eval_item_c(ctx, e.iid);
        if (ctx->err || iv->cnt == 0) { m->state = 2; return m; }
        if (iv->cnt == 1) {
            uint32_t v = apply_sem_vid(ctx, e.ri, iv->vals[0].vid);
            if (v != VID_INVALID && v != VID_SKIP) {
                m->vals[0].cost = iv->vals[0].cost + rc;
                m->vals[0].vid = v;
                m->cnt = 1;
            }
            m->state = 2;
            return m;
        }
    }

    SymCand stack_cands[256];
    SymCand *cands = stack_cands;
    int cands_cap = 256, cands_len = 0;

    for (int ei = 0; ei < sp.edge_cnt; ei++) {
        SymEdgeC e = ctx->sym_edges[sp.edge_start + ei];
        int rc = g_rule_cost[e.ri];
        if (e.iid == -1) {
            if (cands_len >= cands_cap) {
                int ncap = cands_cap * 2;
                SymCand *nc = (cands == stack_cands)
                    ? (SymCand *)malloc((size_t)ncap * sizeof(SymCand))
                    : (SymCand *)realloc(cands, (size_t)ncap * sizeof(SymCand));
                if (!nc) { PyErr_NoMemory(); ctx->err = 1; goto cleanup_sym_cands; }
                if (cands == stack_cands) memcpy(nc, stack_cands, (size_t)cands_len * sizeof(SymCand));
                cands = nc;
                cands_cap = ncap;
            }
            cands[cands_len].cost = rc;
            cands[cands_len].ri = e.ri;
            cands[cands_len].idx = 0;
            cands[cands_len].kids_vid = ctx->vid_empty;
            cands_len++;
        } else {
            MemoNode *iv = eval_item_c(ctx, e.iid);
            if (ctx->err) goto cleanup_sym_cands;
            for (int idx = 0; idx < iv->cnt; idx++) {
                if (cands_len >= cands_cap) {
                    int ncap = cands_cap * 2;
                    SymCand *nc = (cands == stack_cands)
                        ? (SymCand *)malloc((size_t)ncap * sizeof(SymCand))
                        : (SymCand *)realloc(cands, (size_t)ncap * sizeof(SymCand));
                    if (!nc) { PyErr_NoMemory(); ctx->err = 1; goto cleanup_sym_cands; }
                    if (cands == stack_cands) memcpy(nc, stack_cands, (size_t)cands_len * sizeof(SymCand));
                    cands = nc;
                    cands_cap = ncap;
                }
                cands[cands_len].cost = iv->vals[idx].cost + rc;
                cands[cands_len].ri = e.ri;
                cands[cands_len].idx = idx;
                cands[cands_len].kids_vid = iv->vals[idx].vid;
                cands_len++;
            }
        }
    }

    if (cands_len == 0) goto cleanup_sym_cands;
    if (cands_len > 1) {
        qsort(cands, (size_t)cands_len, sizeof(SymCand), cmp_sym_cand);
    }

    VidSet seen;
    vidset_init(&seen);

    CostVid stack_uniq[64];
    CostVid *uniq = stack_uniq;
    int uniq_cap = 64, uniq_len = 0;
    int kth_set = 0, kth = 0;

    for (int i = 0; i < cands_len; i++) {
        int c = cands[i].cost;
        if (kth_set && c > kth) { note_drop(m, c); break; }
        uint32_t v = apply_sem_vid(ctx, cands[i].ri, cands[i].kids_vid);
        if (v == VID_INVALID) break;
        if (v == VID_SKIP) continue;
        int ins = vidset_insert(&seen, v);
        if (ins < 0) { PyErr_NoMemory(); ctx->err = 1; break; }
        if (ins > 0) {
            if (uniq_len >= uniq_cap) {
                int ncap = uniq_cap * 2;
                CostVid *nu = (uniq == stack_uniq)
                    ? (CostVid *)malloc((size_t)ncap * sizeof(CostVid))
                    : (CostVid *)realloc(uniq, (size_t)ncap * sizeof(CostVid));
                if (!nu) { PyErr_NoMemory(); ctx->err = 1; break; }
                if (uniq == stack_uniq) memcpy(nu, stack_uniq, (size_t)uniq_len * sizeof(CostVid));
                uniq = nu;
                uniq_cap = ncap;
            }
            uniq[uniq_len].cost = c;
            uniq[uniq_len].vid = v;
            uniq_len++;
            if (uniq_len == g_top_k && !kth_set) {
                kth = c;
                kth_set = 1;
            }
        }
    }
    vidset_free(&seen);

    if (!ctx->err) {
        finalize_top_k(ctx, uniq, uniq_len, (sid == 0) ? 1 : 0, m);
    }
    if (uniq != stack_uniq) free(uniq);

cleanup_sym_cands:
    if (cands != stack_cands) free(cands);
    m->state = 2;
    return m;
}

#define COST_INF INT_MAX
/* 루트의 최소 비용 읽기 집합이 K-최선 절단 때문에 빠졌을 수 있는가 (ksem._best_truncated 와 같은 규칙, #245).
 * 규칙 비용이 0 이상이므로 노드 X 에서 비용 d 로 버린 값은 루트에서 d + out(X) 이상인 읽기만 만든다.
 * out(X) = X 를 품는 바깥 문맥의 최소 비용. 버린 값마다 d + out(X) > 루트 최소 비용이면 거짓. */
static int best_truncated_c(const EvalCtx *ctx, int sym_len, int item_len, int root_min) {
    int any = 0;
    for (int i = 0; i < sym_len && !any; i++) any = ctx->memo_sym[i].dropped;
    for (int i = 0; i < item_len && !any; i++) any = ctx->memo_item[i].dropped;
    if (!any) return 0;
    int *out_s = (int *)malloc((size_t)(sym_len > 0 ? sym_len : 1) * sizeof(int));
    int *out_i = (int *)malloc((size_t)(item_len > 0 ? item_len : 1) * sizeof(int));
    if (!out_s || !out_i) { free(out_s); free(out_i); return 1; } /* 메모리가 없으면 보수적으로 잘림 */
    for (int i = 0; i < sym_len; i++) out_s[i] = COST_INF;
    for (int i = 0; i < item_len; i++) out_i[i] = COST_INF;
    out_s[0] = 0;
    int changed = 1;
    while (changed) {
        changed = 0;
        for (int sid = 0; sid < sym_len; sid++) {
            if (out_s[sid] == COST_INF || ctx->memo_sym[sid].state != 2) continue;
            DagSpan sp = ctx->sym_dag[sid];
            for (int ei = 0; ei < sp.edge_cnt; ei++) {
                SymEdgeC e = ctx->sym_edges[sp.edge_start + ei];
                if (e.iid < 0) continue;
                int v = out_s[sid] + g_rule_cost[e.ri];
                if (v < out_i[e.iid]) { out_i[e.iid] = v; changed = 1; }
            }
        }
        for (int iid = 0; iid < item_len; iid++) {
            if (out_i[iid] == COST_INF || ctx->memo_item[iid].state != 2) continue;
            int base = out_i[iid];
            DagSpan sp = ctx->item_dag[iid];
            for (int ei = 0; ei < sp.edge_cnt; ei++) {
                ItemEdgeC e = ctx->item_edges[sp.edge_start + ei];
                int ci = 0, pi = 0;
                if (!e.is_term) {
                    const MemoNode *ch = &ctx->memo_sym[e.csid];
                    if (ch->state != 2 || ch->cnt == 0) continue;
                    ci = ch->vals[0].cost;
                }
                if (e.prev_iid >= 0) {
                    const MemoNode *pv = &ctx->memo_item[e.prev_iid];
                    if (pv->state != 2 || pv->cnt == 0) continue;
                    pi = pv->vals[0].cost;
                }
                if (e.prev_iid >= 0 && base + ci < out_i[e.prev_iid]) { out_i[e.prev_iid] = base + ci; changed = 1; }
                if (!e.is_term && base + pi < out_s[e.csid]) { out_s[e.csid] = base + pi; changed = 1; }
            }
        }
    }
    int res = 0;
    for (int i = 0; i < sym_len && !res; i++)
        if (ctx->memo_sym[i].dropped && out_s[i] != COST_INF && ctx->memo_sym[i].drop_cost + out_s[i] <= root_min) res = 1;
    for (int i = 0; i < item_len && !res; i++)
        if (ctx->memo_item[i].dropped && out_i[i] != COST_INF && ctx->memo_item[i].drop_cost + out_i[i] <= root_min) res = 1;
    free(out_s);
    free(out_i);
    return res;
}

static int init_eval_ctx(EvalCtx *ctx) {
    memset(ctx, 0, sizeof(*ctx));
    ctx->vals_cap = 1024;
    ctx->vals = (ValEntry *)malloc((size_t)ctx->vals_cap * sizeof(ValEntry));
    ctx->ht_cap = 2048;
    ctx->ht_buckets = (int32_t *)malloc((size_t)ctx->ht_cap * sizeof(int32_t));
    ctx->tup_cap = 4096;
    ctx->tup_pool = (uint32_t *)malloc((size_t)ctx->tup_cap * sizeof(uint32_t));
    if (!ctx->vals || !ctx->ht_buckets || !ctx->tup_pool) {
        PyErr_NoMemory();
        ctx->err = 1;
        return -1;
    }
    memset(ctx->ht_buckets, -1, (size_t)ctx->ht_cap * sizeof(int32_t));

    /* vid 0 = empty tuple () */
    Py_INCREF(g_empty_tuple);
    ValEntry ve0;
    ve0.is_tup = 1;
    ve0.repr_ready = 0;
    ve0.arity = 0;
    ve0.tup_off = 0;
    ve0.hash = 1ULL;
    ve0.repr_off = 0;
    ve0.repr_len = 0;
    ve0.obj = g_empty_tuple;
    ctx->vid_empty = vt_push_entry(ctx, ve0);

    ctx->vid_leaf = vt_intern_pyobj(ctx, g_s_leaf);
    ctx->vid_of   = vt_intern_pyobj(ctx, g_s_of);
    ctx->vid_mod  = vt_intern_pyobj(ctx, g_s_mod);
    ctx->vid_gen  = vt_intern_pyobj(ctx, g_s_gen);
    ctx->vid_and  = vt_intern_pyobj(ctx, g_s_and);
    ctx->vid_or   = vt_intern_pyobj(ctx, g_s_or);
    ctx->vid_ADV  = vt_intern_pyobj(ctx, g_s_ADV);
    ctx->vid_COND = vt_intern_pyobj(ctx, g_s_COND);
    ctx->vid_EXC  = vt_intern_pyobj(ctx, g_s_EXC);
    ctx->vid_OBJ  = vt_intern_pyobj(ctx, g_s_OBJ);
    ctx->vid_DAT  = vt_intern_pyobj(ctx, g_s_DAT);
    ctx->vid_INS  = vt_intern_pyobj(ctx, g_s_INS);
    ctx->vid_NOM  = vt_intern_pyobj(ctx, g_s_NOM);
    ctx->vid_TOP  = vt_intern_pyobj(ctx, g_s_TOP);
    ctx->vid_COM  = vt_intern_pyobj(ctx, g_s_COM);
    for (int i = 0; i < 5; i++) {
        ctx->vid_or_words[i] = vt_intern_pyobj(ctx, g_or_words[i]);
    }
    for (int ri = 0; ri < g_num_rules; ri++) {
        if (g_rule_tag[ri] && g_rule_tag[ri] != Py_None) {
            ctx->rule_tag_vid[ri] = vt_intern_pyobj(ctx, g_rule_tag[ri]);
        } else {
            ctx->rule_tag_vid[ri] = VID_INVALID;
        }
    }
    return ctx->err ? -1 : 0;
}

static void free_eval_ctx(EvalCtx *ctx) {
    if (ctx->vals) {
        for (uint32_t i = 0; i < ctx->vals_len; i++) {
            Py_XDECREF(ctx->vals[i].obj);
        }
        free(ctx->vals);
    }
    free(ctx->ht_buckets);
    free(ctx->tup_pool);
    free(ctx->repr_buf);
    free(ctx->sbuf.data);
}

static PyObject *py_parse_eval(PyObject *self, PyObject *args) {
    (void)self;
    PyObject *lat_obj;
    int start_sym;
    if (!g_ready || !g_sem_ready) {
        PyErr_SetString(PyExc_RuntimeError, "grammar/sem not initialized");
        return NULL;
    }
    if (!PyArg_ParseTuple(args, "Oi", &lat_obj, &start_sym)) {
        return NULL;
    }

    int n = 0, best_k = 0;
    int rc = run_earley_core(lat_obj, start_sym, &n, &best_k);
    if (rc < 0) return NULL;
    if (rc == 0) {
        return Py_BuildValue("(OiO)", Py_False, best_k, Py_False);
    }

    PyObject **lat_cells = PySequence_Fast_ITEMS(lat_obj);

    EvalCtx ctx;
    if (init_eval_ctx(&ctx) < 0) {
        clear_active_slots();
        free_eval_ctx(&ctx);
        if (!PyErr_Occurred()) PyErr_NoMemory();
        return NULL;
    }

    int sym_cap = 256, sym_len = 0;
    SymKey *sym_q = (SymKey *)malloc((size_t)sym_cap * sizeof(SymKey));
    DagSpan *sym_dag = (DagSpan *)malloc((size_t)sym_cap * sizeof(DagSpan));
    int se_cap = 512, se_len = 0;
    SymEdgeC *sym_edges = (SymEdgeC *)malloc((size_t)se_cap * sizeof(SymEdgeC));

    int item_cap = 512, item_len = 0;
    int32_t *item_q = (int32_t *)malloc((size_t)item_cap * sizeof(int32_t));
    DagSpan *item_dag = (DagSpan *)malloc((size_t)item_cap * sizeof(DagSpan));
    int ie_cap = 1024, ie_len = 0;
    ItemEdgeC *item_edges = (ItemEdgeC *)malloc((size_t)ie_cap * sizeof(ItemEdgeC));

    int32_t *item_map = (int32_t *)malloc((size_t)(g_items_len + 1) * sizeof(int32_t));
    MemoNode *memo_sym = NULL;
    MemoNode *memo_item = NULL;
    PyObject *out_list = NULL;
    int best_trunc = 0;

    if (!sym_q || !sym_dag || !sym_edges || !item_q || !item_dag || !item_edges || !item_map) {
        goto oom_eval;
    }
    memset(item_map, -1, (size_t)(g_items_len + 1) * sizeof(int32_t));

    g_sym_map[sym_map_idx(start_sym, 0, n)] = 0;
    sym_q[sym_len++] = (SymKey){start_sym, 0, n};

    int si = 0, ii = 0;
    while (si < sym_len || ii < item_len) {
        while (si < sym_len) {
            int cur_sid = si;
            SymKey sk = sym_q[si++];
            int cnt = g_by_lhs_cnt[sk.sym];
            int estart = se_len;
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
                            if (!nq) goto oom_eval;
                            item_q = nq;
                            DagSpan *nd = (DagSpan *)realloc(item_dag, (size_t)item_cap * sizeof(DagSpan));
                            if (!nd) goto oom_eval;
                            item_dag = nd;
                        }
                        item_q[item_len++] = slot;
                    }
                }
                if (se_len >= se_cap) {
                    se_cap *= 2;
                    SymEdgeC *ne = (SymEdgeC *)realloc(sym_edges, (size_t)se_cap * sizeof(SymEdgeC));
                    if (!ne) goto oom_eval;
                    sym_edges = ne;
                }
                sym_edges[se_len].ri = ri;
                sym_edges[se_len].iid = iid;
                se_len++;
            }
            sym_dag[cur_sid].edge_start = estart;
            sym_dag[cur_sid].edge_cnt = se_len - estart;
        }

        while (ii < item_len) {
            int cur_iid = ii;
            int32_t slot = item_q[ii++];
            int ri = g_items[slot].ri;
            int dot = g_items[slot].dot;
            int org = g_items[slot].org;
            int k = g_items[slot].k;
            int estart = ie_len;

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
                            if (!nq) goto oom_eval;
                            item_q = nq;
                            DagSpan *nd = (DagSpan *)realloc(item_dag, (size_t)item_cap * sizeof(DagSpan));
                            if (!nd) goto oom_eval;
                            item_dag = nd;
                        }
                        item_q[item_len++] = pslot;
                    }
                }
                if (ie_len >= ie_cap) {
                    ie_cap *= 2;
                    ItemEdgeC *ne = (ItemEdgeC *)realloc(item_edges, (size_t)ie_cap * sizeof(ItemEdgeC));
                    if (!ne) goto oom_eval;
                    item_edges = ne;
                }
                item_edges[ie_len].prev_iid = prev_iid;
                if (e->stem_idx >= 0) {
                    PyObject *stem = get_lattice_stem(lat_cells, e->m, e->stem_idx);
                    uint32_t svid = vt_intern_pyobj(&ctx, stem);
                    if (svid == VID_INVALID) goto err_during_dag;
                    item_edges[ie_len].is_term = 1;
                    item_edges[ie_len].csid = -1;
                    item_edges[ie_len].stem_vid = svid;
                } else {
                    size_t smi = sym_map_idx(e->sym, e->m, k);
                    int32_t csid = g_sym_map[smi];
                    if (csid == -1) {
                        csid = sym_len;
                        g_sym_map[smi] = csid;
                        if (sym_len >= sym_cap) {
                            sym_cap *= 2;
                            SymKey *nq = (SymKey *)realloc(sym_q, (size_t)sym_cap * sizeof(SymKey));
                            if (!nq) goto oom_eval;
                            sym_q = nq;
                            DagSpan *nd = (DagSpan *)realloc(sym_dag, (size_t)sym_cap * sizeof(DagSpan));
                            if (!nd) goto oom_eval;
                            sym_dag = nd;
                        }
                        sym_q[sym_len++] = (SymKey){e->sym, e->m, k};
                    }
                    item_edges[ie_len].is_term = 0;
                    item_edges[ie_len].csid = csid;
                    item_edges[ie_len].stem_vid = VID_INVALID;
                }
                ie_len++;
                bcur = e->next;
            }
            item_dag[cur_iid].edge_start = estart;
            item_dag[cur_iid].edge_cnt = ie_len - estart;
        }
    }

    for (int s = 0; s < sym_len; s++) {
        g_sym_map[sym_map_idx(sym_q[s].sym, sym_q[s].i, sym_q[s].j)] = -1;
    }
    clear_active_slots();

    memo_sym = (MemoNode *)calloc((size_t)(sym_len > 0 ? sym_len : 1), sizeof(MemoNode));
    memo_item = (MemoNode *)calloc((size_t)(item_len > 0 ? item_len : 1), sizeof(MemoNode));
    if (!memo_sym || !memo_item) goto oom_post_clear;

    ctx.sym_dag = sym_dag;
    ctx.sym_edges = sym_edges;
    ctx.item_dag = item_dag;
    ctx.item_edges = item_edges;
    ctx.memo_sym = memo_sym;
    ctx.memo_item = memo_item;

    MemoNode *root = eval_sym_c(&ctx, 0);
    if (ctx.err) {
        if (!PyErr_Occurred()) PyErr_NoMemory();
        goto cleanup_all;
    }

    best_trunc = (root->cnt > 0) ? best_truncated_c(&ctx, sym_len, item_len, root->vals[0].cost) : 0;
    out_list = PyList_New(root->cnt);
    if (!out_list) goto cleanup_all;
    for (int i = 0; i < root->cnt; i++) {
        PyObject *val_obj = vt_materialize(&ctx, root->vals[i].vid);
        if (!val_obj) {
            Py_DECREF(out_list);
            out_list = NULL;
            if (!PyErr_Occurred()) PyErr_NoMemory();
            goto cleanup_all;
        }
        PyObject *pair = Py_BuildValue("(iO)", root->vals[i].cost, val_obj);
        if (!pair) {
            Py_DECREF(out_list);
            out_list = NULL;
            goto cleanup_all;
        }
        PyList_SET_ITEM(out_list, i, pair);
    }

cleanup_all:
    free_eval_ctx(&ctx);
    free(memo_sym);
    free(memo_item);
    free(sym_q);
    free(sym_dag);
    free(sym_edges);
    free(item_q);
    free(item_dag);
    free(item_edges);
    free(item_map);

    if (!out_list) return NULL;
    return Py_BuildValue("(ONO)", Py_True, out_list, best_trunc ? Py_True : Py_False);

oom_eval:
    PyErr_NoMemory();
err_during_dag:
    for (int s = 0; s < sym_len; s++) {
        g_sym_map[sym_map_idx(sym_q[s].sym, sym_q[s].i, sym_q[s].j)] = -1;
    }
    clear_active_slots();
    if (!PyErr_Occurred()) PyErr_NoMemory();
    goto cleanup_all;

oom_post_clear:
    PyErr_NoMemory();
    goto cleanup_all;
}

static PyMethodDef KsemFastMethods[] = {
    {"init_grammar", py_init_grammar, METH_VARARGS, "Initialize Earley grammar tables."},
    {"init_sem", py_init_sem, METH_VARARGS, "Initialize lazy K-best semantic rule tables."},
    {"parse_dag", py_parse_dag, METH_VARARGS, "Run Earley recognition and return reachable SPPF DAG."},
    {"parse_eval", py_parse_eval, METH_VARARGS, "Run Earley recognition and evaluate K-best semantics in C."},
    {NULL, NULL, 0, NULL}
};

static struct PyModuleDef ksemfastmodule = {
    PyModuleDef_HEAD_INIT,
    "_ksem_fast",
    "C-accelerated Earley parser and hash-consed K-best attribute evaluator for ksem.",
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
