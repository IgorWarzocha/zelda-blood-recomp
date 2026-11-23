#pragma once

enum CgFpLaneRoute {
    CG_FP_LANE_DIV_ACCEPT,
    CG_FP_LANE_ARITHMETIC,
    CG_FP_LANE_ARITHMETIC_FZ,
    CG_FP_LANE_MINMAX_NAN,
    CG_FP_LANE_DIRECTED,
    CG_FP_LANE_OTHER_MODE,
    CG_FP_LANE_ROUTES,
};

enum CgFpLaneShape { CG_FP_LANE_2S, CG_FP_LANE_4S, CG_FP_LANE_2D, CG_FP_LANE_SHAPES };

void cg_fp_lane_observe(enum CgFpLaneRoute route, enum CgFpLaneShape shape,
                        unsigned op, unsigned mask);
